use std::path::Path;
use std::time::Duration;

use fret_base::{BaseRuntime, CONTROL_TAGS, WriteOutcome};
use fret_core::{
    EditPhase, FrameClockSample, InputEvent, KeyCode, KeyStroke, NodeId, NodeKind, NodeStyle,
    PointerButton, PointerId, PseudoState, SeatId, UiAction, UiTree, WakeDemand,
    behaviors::MotionProperty,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{
    BlueprintDraft, DataStore, MountId, SandboxPolicy, SurfaceEnvironment, UiBlueprint, UiValue,
    parse_blueprint,
    patch::{EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};

use crate::fixture::find_by_key;
use crate::menu_trigger_activation::collect_files;

struct Scene {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    viewport: [f32; 2],
    font_scale: f32,
    frame: u64,
    time_ms: u64,
}

impl Scene {
    fn new(source: &str) -> Self {
        Self::from_blueprint(parse_blueprint(source).unwrap(), "Main", [600.0, 400.0])
    }

    fn new_with_store(source: &str, store: DataStore) -> Self {
        Self::from_blueprint_with(
            parse_blueprint(source).unwrap(),
            "Main",
            store,
            [600.0, 400.0],
            SurfaceEnvironment::new(ViewportMetrics::new([600.0, 400.0]), 1.0, 1.0),
        )
    }

    fn from_app_source(source: &str, viewport: [f32; 2]) -> Self {
        Self::from_app_source_env(
            source,
            SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0),
        )
    }

    fn from_app_source_env(source: &str, env: SurfaceEnvironment) -> Self {
        let manifest = r#"
[package]
name = "carousel_embla_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"#;
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = vec![
            ("test/fret.toml".into(), manifest.as_bytes().to_vec()),
            ("test/src/main.fret".into(), source.as_bytes().to_vec()),
        ];
        for package in ["registries/fret-ui-app", "registries/fret-ui-icons"] {
            collect_files(&workspace, package, &mut files);
        }
        files[2..].sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let blueprint = UiBlueprint::from_package_files("test", files).unwrap();
        let viewport = env.viewport.size;
        Self::from_blueprint_with(blueprint, "Main", DataStore::new(), viewport, env)
    }

    fn from_story_env(env: SurfaceEnvironment) -> Self {
        let story_source =
            include_str!("../../../../registries/stories/src/app/compound_carousel.fret");
        let manifest = r#"
[package]
name = "compound_carousel_story_check"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"#;
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = vec![
            ("story/fret.toml".into(), manifest.as_bytes().to_vec()),
            (
                "story/src/main.fret".into(),
                story_source.as_bytes().to_vec(),
            ),
        ];
        for package in [
            "registries/fret-ui-app",
            "registries/fret-ui-icons",
            "registries/stories/src/app/support",
        ] {
            if package.ends_with("support") {
                let mut support = Vec::new();
                collect_files(&workspace, package, &mut support);
                for (path, bytes) in support {
                    let rel = path.strip_prefix("registries/stories/src/app/").unwrap();
                    files.push((format!("story/src/{rel}"), bytes));
                }
            } else {
                collect_files(&workspace, package, &mut files);
            }
        }
        files[2..].sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let blueprint = UiBlueprint::from_package_files("story", files).unwrap();
        let viewport = env.viewport.size;
        Self::from_blueprint_with(blueprint, "Story", DataStore::new(), viewport, env)
    }

    fn from_blueprint(blueprint: UiBlueprint, entry: &str, viewport: [f32; 2]) -> Self {
        Self::from_blueprint_with(
            blueprint,
            entry,
            DataStore::new(),
            viewport,
            SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0),
        )
    }

    fn from_blueprint_with(
        blueprint: UiBlueprint,
        entry: &str,
        mut store: DataStore,
        viewport: [f32; 2],
        env: SurfaceEnvironment,
    ) -> Self {
        let mut tree = UiTree::new();
        let mut base = BaseRuntime::default();
        let font_scale = env.font_scale;
        let mount = base
            .mount(
                &mut tree,
                &mut store,
                blueprint,
                entry,
                MountOptions::default()
                    .with(|options| options.environment = EnvironmentScope::Initial(env)),
            )
            .unwrap();
        let mut scene = Self {
            base,
            tree,
            store,
            mount,
            viewport,
            font_scale,
            frame: 0,
            time_ms: 0,
        };
        scene.layout_with(viewport);
        scene
    }

    fn layout(&mut self) {
        self.layout_with(self.viewport);
    }

    fn layout_with(&mut self, size: [f32; 2]) {
        self.viewport = size;
        let mut metrics = ViewportMetrics::new(size);
        metrics.root_font_size = 16.0 * self.font_scale;
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.tree.layout(LayoutPass::new(metrics));
        self.base.sync_layout(&mut self.tree);
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
    }

    fn node(&self, key: &str) -> NodeId {
        find_by_key(&self.tree, &self.store, &self.mount, self.mount.root(), key)
            .unwrap_or_else(|| panic!("missing node `{key}`"))
    }

    fn page(&self, key: &str) -> i64 {
        let id = self.base.control(self.node(key)).unwrap();
        self.base
            .state(id)
            .unwrap()
            .accepted_value()
            .as_i64()
            .unwrap()
    }

    fn attr(&self, key: &str, name: &str) -> Option<&str> {
        self.tree.state_attr(self.node(key), name)
    }

    fn center(&self, key: &str) -> [f32; 2] {
        let b = self.tree.visual_bounds(self.node(key)).unwrap();
        [b.x + b.width * 0.5, b.y + b.height * 0.5]
    }

    fn translate_x(&mut self, key: &str) -> f32 {
        self.tree
            .motion_sample(self.node(key), MotionProperty::TranslateX)
            .map_or(0.0, |s| s[0])
    }

    fn translate_y(&mut self, key: &str) -> f32 {
        self.tree
            .motion_sample(self.node(key), MotionProperty::TranslateY)
            .map_or(0.0, |s| s[0])
    }

    fn wake(&self) -> WakeDemand {
        self.base
            .surface_timer_wake_demand(&self.tree, self.mount.root(), self.time_ms * 1_000_000)
            .demand
    }

    fn sample_time(&mut self, ms: u64) {
        self.time_ms = ms;
        self.base.sample_timer_time(&self.tree, ms * 1_000_000);
    }

    fn step_ms(&mut self, dt_ms: u64) {
        self.frame += 1;
        self.time_ms += dt_ms;
        self.base.advance_with_timer_clock(
            &mut self.tree,
            &mut self.store,
            FrameClockSample {
                frame_epoch: self.frame,
                dt_seconds: dt_ms as f32 / 1000.0,
                monotonic_ns: self.time_ms * 1_000_000,
            },
        );
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
    }

    fn settle(&mut self, max_frames: usize) {
        self.settle_dt(max_frames, 16);
    }

    fn settle_dt(&mut self, max_frames: usize, dt_ms: u64) {
        for _ in 0..max_frames {
            if self.wake() != WakeDemand::ContinuousFrame {
                return;
            }
            self.step_ms(dt_ms);
        }
        panic!(
            "carousel failed to settle within {max_frames} frames at dt={dt_ms}ms; wake={:?}",
            self.wake()
        );
    }

    fn send(&mut self, event: InputEvent) {
        let surface = self.mount.root();
        let _ = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            surface,
            event,
            Default::default(),
        );
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
    }

    fn click_point(&mut self, point: [f32; 2]) {
        self.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        self.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    }

    fn click_and_take_actions(&mut self, point: [f32; 2]) -> Vec<UiAction> {
        let surface = self.mount.root();
        let _ = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            surface,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point),
            Default::default(),
        );
        let _ = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            surface,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point),
            Default::default(),
        );
        let actions = self
            .store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        actions
    }

    fn click(&mut self, key: &str) {
        self.click_point(self.center(key));
    }

    fn key(&mut self, code: KeyCode) {
        self.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(code, Default::default()),
            repeat: false,
        });
    }

    fn drag_x(&mut self, start: [f32; 2], dx: f32, steps: u64, step_ms: u64) {
        self.sample_time(self.time_ms);
        self.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        let mut prev = start;
        for step in 1..=steps {
            self.sample_time(self.time_ms + step_ms);
            let frac = step as f32 / steps as f32;
            let point = [start[0] + dx * frac, start[1]];
            let delta = [point[0] - prev[0], 0.0];
            self.send(PointerPhase::Move(delta).at(PointerId::Mouse, point));
            prev = point;
        }
        self.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, prev));
    }
}

#[test]
fn discrete_backwards_compat_hides_inactive_slides_and_exposes_outputs() {
    let source = r#"@fret(1)
export component Main() {
    col(w: 400px, h: 200px) {
        carousel &car(key: "car", w: 300px, h: 120px) {
            col(w: 300px, h: 120px, gap: 4px) {
                row(key: "vp", w: 300px, h: 80px) @wire(headless::Carousel::Viewport) as part viewport {
                    row(key: "s1", w: 300px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s2", w: 300px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s3", w: 300px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                }
                row(w: 300px, h: 24px, gap: 4px) {
                    button(key: "prev", w: 24px, h: 24px) @wire(headless::Carousel::Previous) as part previous
                    button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
                    button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                    button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                    button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                }
            }
        }
        text(f"{&car.page_count}", key: "out_pages")
        row(key: "out_prev", disabled: !&car.can_prev)
        row(key: "out_next", disabled: !&car.can_next)
    }
}
"#;
    let mut scene = Scene::new(source);
    assert!(scene.tree.eligibility(scene.node("s1")).is_painted());
    assert!(!scene.tree.eligibility(scene.node("s2")).is_painted());
    assert!(!scene.tree.eligibility(scene.node("s3")).is_painted());
    assert_eq!(scene.attr("s1", "data-in-view"), Some("true"));
    assert_eq!(scene.attr("s2", "data-in-view"), Some("false"));
    assert_eq!(scene.attr("car", "data-can-prev"), Some("false"));
    assert_eq!(scene.attr("car", "data-can-next"), Some("true"));
    assert_eq!(scene.attr("car", "data-settling"), Some("false"));
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("d1"))
            .contains(PseudoState::SELECTED)
    );
    assert!(
        !scene
            .tree
            .pseudo_state(scene.node("d2"))
            .contains(PseudoState::SELECTED)
    );
    assert_eq!(
        scene
            .tree
            .text_content(scene.node("out_pages"))
            .unwrap()
            .as_str(),
        "3"
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_prev"), "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_next"), "disabled"),
        Some(UiValue::Bool(false))
    );

    scene.click("next");
    assert_eq!(scene.page("car"), 2);
    assert!(!scene.tree.eligibility(scene.node("s1")).is_painted());
    assert!(scene.tree.eligibility(scene.node("s2")).is_painted());
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("d2"))
            .contains(PseudoState::SELECTED)
    );
    assert_eq!(scene.attr("car", "data-can-prev"), Some("true"));
    assert_eq!(scene.attr("car", "data-can-next"), Some("true"));
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_prev"), "disabled"),
        Some(UiValue::Bool(false))
    );
}

#[test]
fn continuous_track_drag_spring_settle_mid_flight_catch_and_single_commit() {
    let source = r#"@fret(1)
action page_changed(Int)
export component Main() {
    state page: Int = 1
    col(w: 400px, h: 200px) {
        carousel &car(key: "car", w: 300px, h: 140px, page <=> page) {
            on change(v) => emit page_changed(v)
            frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(key: "s1", w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s2", w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s3", w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                }
            }
            button(key: "next", w: 30px, h: 24px) @wire(headless::Carousel::Next) as part next
            button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
        }
    }
}
"#;
    let mut scene = Scene::new(source);
    // All slides remain laid out & painted in track mode.
    for key in ["s1", "s2", "s3"] {
        assert!(scene.tree.eligibility(scene.node(key)).is_painted());
    }
    assert!(
        scene
            .tree
            .motion_sample_leased(scene.node("track"), MotionProperty::TranslateX),
        "track channel lease must be active"
    );
    assert!((scene.translate_x("track") - 0.0).abs() < 1e-2);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // 1:1 drag leftward by 80px translates track to -80px live before release, emitting 0 commits mid-drag.
    let start = scene.center("vp");
    scene.sample_time(0);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    scene.sample_time(16);
    scene.send(PointerPhase::Move([-40.0, 0.0]).at(PointerId::Mouse, [start[0] - 40.0, start[1]]));
    scene.sample_time(32);
    scene.send(PointerPhase::Move([-40.0, 0.0]).at(PointerId::Mouse, [start[0] - 80.0, start[1]]));
    assert_eq!(scene.attr("car", "data-dragging"), Some("true"));
    assert!((scene.translate_x("track") - -80.0).abs() < 1.0);
    assert_eq!(scene.attr("s1", "data-in-view"), Some("true"));
    assert_eq!(scene.attr("s2", "data-in-view"), Some("true"));
    assert_eq!(scene.attr("s3", "data-in-view"), Some("false"));
    let mid_drag_actions: Vec<_> = scene
        .store
        .publish_frame(&mut scene.tree, [&mut scene.mount])
        .unwrap()
        .into_published_actions()
        .into_iter()
        .collect();
    assert!(
        mid_drag_actions.is_empty(),
        "must not commit mid-drag: {mid_drag_actions:?}"
    );

    // Release commits exactly ONCE (page 2) and animates smoothly to -300px.
    let surface = scene.mount.root();
    let _ = scene.base.dispatch(
        &mut scene.tree,
        &mut scene.store,
        surface,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [start[0] - 80.0, start[1]]),
        Default::default(),
    );
    let release_actions = scene
        .store
        .publish_frame(&mut scene.tree, [&mut scene.mount])
        .unwrap()
        .into_published_actions();
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    let commit_count = release_actions
        .iter()
        .filter(|a| a.edit_phase() == Some(EditPhase::Commit))
        .count();
    assert!(
        commit_count <= 1,
        "at most 1 commit per drag release, got {commit_count}: {release_actions:?}"
    );
    assert_eq!(scene.page("car"), 2);
    assert_eq!(scene.attr("car", "data-settling"), Some("true"));
    assert_eq!(scene.wake(), WakeDemand::ContinuousFrame);
    scene.settle(240);
    assert_eq!(scene.attr("car", "data-settling"), Some("false"));
    assert_eq!(scene.wake(), WakeDemand::Parked);
    assert!((scene.translate_x("track") - -300.0).abs() < 0.2);
    assert_eq!(scene.attr("s1", "data-in-view"), Some("false"));
    assert_eq!(scene.attr("s2", "data-in-view"), Some("true"));

    // Mid-flight catch: jump to page 3 (-600px), advance partway, catch with PointerDown.
    scene.click("d3");
    assert_eq!(scene.page("car"), 3);
    assert_eq!(scene.attr("car", "data-settling"), Some("true"));
    scene.step_ms(16);
    scene.step_ms(16);
    scene.step_ms(16);
    let mid_pos = scene.translate_x("track");
    assert!(mid_pos < -310.0 && mid_pos > -590.0, "mid_pos={mid_pos}");

    let catch_point = scene.center("vp");
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, catch_point));
    assert!((scene.translate_x("track") - mid_pos).abs() < 1.0);
    assert_eq!(scene.attr("car", "data-settling"), Some("false"));
    scene.sample_time(scene.time_ms + 16);
    scene.send(
        PointerPhase::Move([20.0, 0.0])
            .at(PointerId::Mouse, [catch_point[0] + 20.0, catch_point[1]]),
    );
    assert!((scene.translate_x("track") - (mid_pos + 20.0)).abs() < 1.5);
    scene.send(
        PointerPhase::Up(PointerButton::Primary)
            .at(PointerId::Mouse, [catch_point[0] + 20.0, catch_point[1]]),
    );
    scene.settle(240);
    assert_eq!(scene.wake(), WakeDemand::Parked);
}

#[test]
fn p1_1_long_track_60hz_120hz_and_max_response_deterministically_park() {
    let make = |response: f32| {
        format!(
            r#"@fret(1)
export component Main() {{
    carousel(key: "car", w: 300px, h: 140px, spring_response: {response}) {{
        col(w: 300px, h: 140px, gap: 4px) {{
            frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {{
                row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {{
                    row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                }}
            }}
            row(w: 300px, h: 24px, gap: 4px) {{
                button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d4", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d5", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            }}
        }}
    }}
}}"#
        )
    };

    // 60Hz (16ms), default response=0.34, page 4 (-900px) -> page 5 (-1200px) (exact P1-1 repro!)
    let mut s60 = Scene::new(&make(0.34));
    s60.click("d4");
    s60.settle_dt(240, 16);
    assert!((s60.translate_x("track") - -900.0).abs() < 1e-3);
    s60.click("d5");
    s60.settle_dt(240, 16);
    assert_eq!(s60.attr("car", "data-settling"), Some("false"));
    assert_eq!(s60.wake(), WakeDemand::Parked);
    assert!((s60.translate_x("track") - -1200.0).abs() < 1e-3);

    // 120Hz (8ms), default response=0.34, page 1 -> page 3 (-600px) -> page 5 (-1200px)
    let mut s120 = Scene::new(&make(0.34));
    s120.click("d3");
    s120.settle_dt(480, 8);
    assert_eq!(s120.wake(), WakeDemand::Parked);
    assert!((s120.translate_x("track") - -600.0).abs() < 1e-3);
    s120.click("d5");
    s120.settle_dt(480, 8);
    assert_eq!(s120.wake(), WakeDemand::Parked);
    assert!((s120.translate_x("track") - -1200.0).abs() < 1e-3);

    // Max spring_response=1.5 at 60Hz and 120Hz
    let mut slow = Scene::new(&make(1.5));
    slow.click("d5");
    slow.settle_dt(400, 16);
    assert_eq!(slow.attr("car", "data-settling"), Some("false"));
    assert_eq!(slow.wake(), WakeDemand::Parked);
    assert!((slow.translate_x("track") - -1200.0).abs() < 1e-3);
}

#[test]
fn p1_2_mid_flight_resize_rtl_axis_switch_slide_removal_and_drag_free_reclamp() {
    // 1. Mid-flight resize (300px -> 200px while traveling page 1 -> page 2)
    let resize_src = r#"@fret(1)
extern width: Number
export component Main() {
    carousel(key: "car", w: width * 1px, h: 140px) {
        frame(key: "vp", w: width * 1px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: width * 1px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: width * 1px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(w: width * 1px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(w: width * 1px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            }
        }
        button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
    }
}
"#;
    let mut store = DataStore::new();
    let width_path = store.path("width");
    assert!(store.set(width_path, 300.0_f64.into()));
    let mut scene = Scene::new_with_store(resize_src, store);
    scene.click("next");
    assert_eq!(scene.page("car"), 2);
    assert_eq!(scene.attr("car", "data-settling"), Some("true"));
    scene.step_ms(16);
    scene.step_ms(16);
    assert!(scene.translate_x("track") < -5.0 && scene.translate_x("track") > -295.0);

    // Resize mid-flight from 300px to 200px.
    assert!(scene.store.set(width_path, 200.0_f64.into()));
    scene.layout();
    scene.settle(240);
    assert_eq!(scene.wake(), WakeDemand::Parked);
    assert!(
        (scene.translate_x("track") - -200.0).abs() < 0.5,
        "mid-flight resize must retarget to -200px, got {}",
        scene.translate_x("track")
    );

    // 2. Mid-flight RTL switch & horizontal->vertical axis switch & slide removal
    let dynamic_src = r#"@fret(1)
extern vertical: Bool
extern rtl: Bool
extern show_third: Bool
export component Main() {
    carousel(
        key: "car",
        w: 200px,
        h: 160px,
        orientation: vertical ? .vertical : .horizontal,
        direction: rtl ? .rtl : .ltr,
    ) {
        col(w: 200px, h: 160px, gap: 4px) {
            frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                flow(
                    key: "track",
                    dir: vertical ? .col : .row,
                    wrap: false,
                    w: 200px,
                    h: 100px,
                ) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    if show_third {
                        row(w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    }
                }
            }
            row(w: 200px, h: 24px, gap: 4px) {
                button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let v_path = store.path("vertical");
    let rtl_path = store.path("rtl");
    let third_path = store.path("show_third");
    let _ = store.set(v_path, false.into());
    let _ = store.set(rtl_path, false.into());
    let _ = store.set(third_path, true.into());
    let mut dyn_scene = Scene::new_with_store(dynamic_src, store);
    // Start moving to page 2, flip RTL mid-flight -> must settle at +200px!
    dyn_scene.click("d2");
    dyn_scene.step_ms(16);
    assert_eq!(dyn_scene.attr("car", "data-settling"), Some("true"));
    let _ = dyn_scene.store.set(rtl_path, true.into());
    dyn_scene.layout();
    dyn_scene.settle(240);
    assert!(
        (dyn_scene.translate_x("track") - 200.0).abs() < 0.5,
        "mid-flight RTL switch must land at +200px, got {}",
        dyn_scene.translate_x("track")
    );
    // Switch LTR, move to page 3, remove slide 3 mid-flight -> page clamps to 2 (-200px).
    let _ = dyn_scene.store.set(rtl_path, false.into());
    dyn_scene.layout();
    dyn_scene.click("d3");
    dyn_scene.step_ms(16);
    let _ = dyn_scene.store.set(third_path, false.into());
    dyn_scene.layout();
    dyn_scene.settle(240);
    assert!(
        dyn_scene
            .tree
            .pseudo_state(dyn_scene.node("d2"))
            .contains(PseudoState::SELECTED),
        "removing slide 3 mid-flight must clamp active page to 2"
    );
    assert_eq!(dyn_scene.attr("car", "data-can-next"), Some("false"));
    assert!((dyn_scene.translate_x("track") - -200.0).abs() < 0.5);

    // Move to page 1, switch horizontal -> vertical mid-flight -> clears X lease and lands on Y=0.
    dyn_scene.click("d1");
    dyn_scene.step_ms(16);
    let _ = dyn_scene.store.set(v_path, true.into());
    dyn_scene.layout();
    dyn_scene.settle(240);
    assert!(
        !dyn_scene
            .tree
            .motion_sample_leased(dyn_scene.node("track"), MotionProperty::TranslateX),
        "old horizontal lease must be released on axis switch"
    );
    assert!(
        dyn_scene
            .tree
            .motion_sample_leased(dyn_scene.node("track"), MotionProperty::TranslateY)
    );
    assert!((dyn_scene.translate_y("track") - 0.0).abs() < 0.5);

    // 3. Mid-flight drag-free coast resize re-clamps target within new content bounds.
    let free_resize_src = r#"@fret(1)
extern width: Number
export component Main() {
    carousel(key: "car", w: 200px, h: 120px, drag_free: true, contain_scroll: true) {
        frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 200px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: width * 1px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: width * 1px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: width * 1px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let w_path = store.path("width");
    let _ = store.set(w_path, 200.0_f64.into());
    let mut free_scene = Scene::new_with_store(free_resize_src, store);
    let start = free_scene.center("vp");
    free_scene.drag_x(start, -160.0, 4, 10);
    free_scene.step_ms(16);
    assert_eq!(free_scene.attr("car", "data-settling"), Some("true"));
    // Shrink slides to 100px each (total 300px in 200px viewport -> min_offset = -100px).
    let _ = free_scene.store.set(w_path, 100.0_f64.into());
    free_scene.layout();
    free_scene.settle(240);
    let final_x = free_scene.translate_x("track");
    assert!(
        (-100.5..=0.5).contains(&final_x),
        "drag-free coast target must re-clamp into [-100, 0], got {final_x}"
    );
}

#[test]
fn p1_3_progress_bar_nested_inside_legacy_carousel_and_compound_carousel_root() {
    let source = r#"@fret(1)
import {
    Carousel,
    CarouselRoot,
    CarouselContent,
    CarouselItem,
    CarouselNext,
    ProgressBar,
} from "@fret_ui/app"

export component Main() {
    state legacy_page: Int = 1
    state compound_page: Int = 1
    col(w: 480dp, pad: 16dp, gap: 16dp) {
        Carousel(
            key: "legacy_car",
            page <=> legacy_page,
            slides: [
                { id: 1u64, label: "One" },
                { id: 2u64, label: "Two" },
            ],
        ) {
            fill content(slide: slide) {
                ProgressBar(key: f"legacy_pb_{slide.id}", value: 45.0, label: slide.label)
            }
        }
        CarouselRoot(key: "compound_car", page <=> compound_page) {
            CarouselContent(key: "compound_vp") {
                CarouselItem(key: "ci_1", label: "First") {
                    ProgressBar(key: "compound_pb_1", value: 60.0, label: "Upload")
                }
                CarouselItem(key: "ci_2", label: "Second") {
                    ProgressBar(key: "compound_pb_2", value: 90.0, label: "Verify")
                }
            }
            CarouselNext(key: "compound_next")
        }
    }
}
"#;
    let mut scene = Scene::from_app_source(source, [560.0, 520.0]);
    // Legacy Carousel remains discrete (slide 2 hidden) and did NOT adopt ProgressBar's `track` part!
    let legacy_car_id = scene.base.control(scene.node("legacy_car")).unwrap();
    let legacy_slides: Vec<_> = scene
        .base
        .state(legacy_car_id)
        .unwrap()
        .parts()
        .iter()
        .filter(|p| p.owner().part().0 == "slide")
        .map(|p| p.node())
        .collect();
    assert_eq!(legacy_slides.len(), 2);
    assert!(scene.tree.eligibility(legacy_slides[0]).is_painted());
    assert!(
        !scene.tree.eligibility(legacy_slides[1]).is_painted(),
        "legacy Carousel with nested ProgressBar must stay in discrete mode"
    );
    assert!(
        !scene
            .base
            .state(legacy_car_id)
            .unwrap()
            .parts()
            .iter()
            .any(|p| p.owner().part().0 == "carousel_track")
    );

    // Compound CarouselRoot mounts cleanly with nested ProgressBar and animates carousel_track!
    let compound_car_id = scene.base.control(scene.node("compound_car")).unwrap();
    let track_node = scene
        .base
        .state(compound_car_id)
        .unwrap()
        .parts()
        .iter()
        .find(|p| p.owner().part().0 == "carousel_track")
        .expect("CarouselContent must register carousel_track")
        .node();
    scene.click("compound_next");
    scene.settle(240);
    assert_eq!(scene.page("compound_car"), 2);
    let tx = scene
        .tree
        .motion_sample(track_node, MotionProperty::TranslateX)
        .unwrap()[0];
    assert!(
        tx < -100.0,
        "expected compound carousel_track to shift, got {tx}"
    );
}

#[test]
fn p1_4_legacy_carousel_align_layout_skin_and_props_forwarding() {
    let source = r#"@fret(1)
skin CenterAlign {
    align: .center
}

component WrappedCarousel(...root: Props<Layout>) {
    carousel(key: "forwarded_car", w: 300px, h: 120px, ...root) {
        row(key: "f_s1", w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
    }
}

export component Main() {
    col(w: 400px, h: 400px) {
        carousel(key: "direct_center", w: 300px, h: 100px, align: .center) {
            row(key: "dc_s1", w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        carousel(key: "direct_stretch", w: 300px, h: 100px, align: .stretch) {
            row(key: "ds_s1", w: 100px) @wire(headless::Carousel::Slide) as part slide
        }
        carousel(key: "direct_baseline", w: 300px, h: 100px, align: .baseline) {
            row(key: "db_s1", w: 80px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        carousel(key: "skinned_center", w: 300px, h: 100px, skin: CenterAlign) {
            row(key: "sc_s1", w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        WrappedCarousel(align: .center)
    }
}
"#;
    let scene = Scene::new(source);
    // Bare `carousel` defaults to horizontal row flex: align: .center centers a 40px child vertically at y = 30px!
    let direct_car = scene.tree.bounds(scene.node("direct_center")).unwrap();
    let dc_slide = scene.tree.bounds(scene.node("dc_s1")).unwrap();
    assert!(
        ((dc_slide.y - direct_car.y) - 30.0).abs() < 1.0,
        "direct align: .center must center child on cross axis: car={direct_car:?}, slide={dc_slide:?}"
    );
    let ds_slide = scene.tree.bounds(scene.node("ds_s1")).unwrap();
    assert!(
        (ds_slide.height - 100.0).abs() < 1.0,
        "align: .stretch must stretch slide cross-axis height to 100px, got {ds_slide:?}"
    );
    let skinned_car = scene.tree.bounds(scene.node("skinned_center")).unwrap();
    let sc_slide = scene.tree.bounds(scene.node("sc_s1")).unwrap();
    assert!(
        ((sc_slide.y - skinned_car.y) - 30.0).abs() < 1.0,
        "skin align: .center must apply to carousel root: car={skinned_car:?}, slide={sc_slide:?}"
    );
    let fwd_car = scene.tree.bounds(scene.node("forwarded_car")).unwrap();
    let fwd_slide = scene.tree.bounds(scene.node("f_s1")).unwrap();
    assert!(
        ((fwd_slide.y - fwd_car.y) - 40.0).abs() < 1.0,
        "Props<Layout> align: .center must apply to carousel root: car={fwd_car:?}, slide={fwd_slide:?}"
    );
}

#[test]
fn p1_5_track_mode_gates_off_viewport_keyboard_focus_and_rescues_per_seat() {
    let source = r#"@fret(1)
extern page: Int = "car.page"
export component Main() {
    col(w: 400px, h: 240px) {
        button(key: "outside_btn", w: 80px, h: 24px)
        carousel(key: "car", w: 300px, h: 160px, page <=> page, loop: true, snap_align: .center) {
            frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(key: "s1", w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide {
                        button(key: "b1", w: 80px, h: 30px)
                    }
                    row(key: "s2", w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide {
                        button(key: "b2", w: 80px, h: 30px)
                    }
                    row(key: "s3", w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide {
                        button(key: "b3", w: 80px, h: 30px)
                    }
                }
            }
            row(w: 300px, h: 24px, gap: 4px) {
                button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
                button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let page_path = store.path("car.page");
    let _ = store.set(page_path, 1_i64.into());
    let mut scene = Scene::new_with_store(source, store);
    let root = scene.mount.root();
    let b1 = scene.node("b1");
    let b2 = scene.node("b2");
    let b3 = scene.node("b3");
    let outside = scene.node("outside_btn");

    // All slides stay painted, while off-viewport slides (s2, s3) are excluded from Tab order!
    for key in ["s1", "s2", "s3"] {
        assert!(scene.tree.eligibility(scene.node(key)).is_painted());
    }
    let tab_order = scene.tree.sequential_focus_order(root, SeatId::PRIMARY);
    assert!(tab_order.contains(&b1), "in-view b1 must be focusable");
    assert!(
        !tab_order.contains(&b2),
        "off-viewport b2 must NOT be in Tab order: {tab_order:?}"
    );
    assert!(
        !tab_order.contains(&b3),
        "off-viewport b3 must NOT be in Tab order: {tab_order:?}"
    );

    // Multi-seat focus rescue: seat 1 on outside_btn, seat 2 on b1.
    let p2 = SeatId(1);
    assert!(
        scene
            .tree
            .set_focus_for_seat(root, SeatId::PRIMARY, outside)
    );
    assert!(scene.tree.set_focus_for_seat(root, p2, b1));

    // External page change to page 2 -> settle until s1 leaves viewport.
    let _ = scene.store.set(page_path, 2_i64.into());
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.settle(240);
    assert_eq!(scene.attr("s1", "data-in-view"), Some("false"));
    assert_eq!(scene.attr("s2", "data-in-view"), Some("true"));

    assert_eq!(
        scene.tree.focused_for_seat(SeatId::PRIMARY),
        Some(outside),
        "rescuing seat 2 must never steal primary seat focus"
    );
    assert_ne!(
        scene.tree.focused_for_seat(p2),
        Some(b1),
        "seat 2 must be rescued off off-viewport slide 1"
    );
    assert_eq!(scene.tree.focused_for_seat(p2), Some(scene.node("d2")));

    let tab_order_p2 = scene.tree.sequential_focus_order(root, SeatId::PRIMARY);
    assert!(!tab_order_p2.contains(&b1));
    assert!(tab_order_p2.contains(&b2));
    assert!(!tab_order_p2.contains(&b3));
}

#[test]
fn p1_6_track_drag_external_page_change_retires_capture_and_ignores_stale_release() {
    let source = r#"@fret(1)
extern page: Int = "car.page"
export component Main() {
    carousel(key: "car", w: 300px, h: 120px, page <=> page) {
        frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let page_path = store.path("car.page");
    let _ = store.set(page_path, 1_i64.into());
    let mut scene = Scene::new_with_store(source, store);
    let start = scene.center("vp");
    scene.sample_time(0);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    scene.sample_time(16);
    let end = [start[0] - 80.0, start[1]];
    scene.send(PointerPhase::Move([-80.0, 0.0]).at(PointerId::Mouse, end));
    assert_eq!(scene.attr("car", "data-dragging"), Some("true"));
    assert!(
        scene.tree.pointer_capture(PointerId::Mouse).is_some(),
        "track drag must hold pointer capture"
    );

    // Host / sibling carousel switches shared page to 3 mid-drag.
    let _ = scene.store.set(page_path, 3_i64.into());
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    assert_eq!(
        scene.tree.pointer_capture(PointerId::Mouse),
        None,
        "external page change must immediately retire stale drag capture"
    );
    assert_eq!(scene.attr("car", "data-dragging"), Some("false"));

    // Stale PointerUp from old gesture must NOT commit page 4!
    scene.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
    assert_eq!(scene.page("car"), 3);
    scene.settle(240);
    assert!((scene.translate_x("track") - -600.0).abs() < 0.5);
}

#[test]
fn p1_7_drag_free_cancel_capture_loss_and_tap_to_stop_sync() {
    let source = r#"@fret(1)
action page_changed(Int)
export component Main() {
    state page: Int = 1
    carousel(key: "car", w: 200px, h: 120px, page <=> page, drag_free: true) {
        on change(v) => emit page_changed(v)
        frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 200px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    // 1. PointerCancel restores pre-drag stable position (0px) instead of leaving uncommitted offset.
    let mut scene = Scene::new(source);
    let start = scene.center("vp");
    scene.sample_time(0);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    scene.sample_time(16);
    scene
        .send(PointerPhase::Move([-150.0, 0.0]).at(PointerId::Mouse, [start[0] - 150.0, start[1]]));
    assert!((scene.translate_x("track") - -150.0).abs() < 1.0);
    scene.send(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert_eq!(scene.page("car"), 1);
    scene.settle(240);
    assert!(
        (scene.translate_x("track") - 0.0).abs() < 0.5,
        "PointerCancel must restore pre-drag position 0.0, got {}",
        scene.translate_x("track")
    );

    // 2. Window blur mid-drag also restores pre-drag position.
    scene.sample_time(scene.time_ms + 32);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    scene.sample_time(scene.time_ms + 16);
    scene
        .send(PointerPhase::Move([-140.0, 0.0]).at(PointerId::Mouse, [start[0] - 140.0, start[1]]));
    scene.send(InputEvent::WindowFocus(false));
    assert_eq!(scene.page("car"), 1);
    scene.settle(240);
    assert!((scene.translate_x("track") - 0.0).abs() < 0.5);
    scene.send(InputEvent::WindowFocus(true));

    // 3. Tap-to-stop during a fast drag-free coast syncs nearest page with at most 1 commit!
    scene.drag_x(start, -180.0, 4, 8);
    assert!(scene.page("car") >= 2);
    // Step briefly while track is still near slide 2 (-200), then tap to stop!
    scene.step_ms(16);
    let stopped_before = scene.translate_x("track");
    let tap = scene.center("vp");
    let surface = scene.mount.root();
    let _ = scene.base.dispatch(
        &mut scene.tree,
        &mut scene.store,
        surface,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, tap),
        Default::default(),
    );
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    let _ = scene.base.dispatch(
        &mut scene.tree,
        &mut scene.store,
        surface,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, tap),
        Default::default(),
    );
    let tap_actions = scene
        .store
        .publish_frame(&mut scene.tree, [&mut scene.mount])
        .unwrap()
        .into_published_actions();
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    let commits = tap_actions
        .iter()
        .filter(|a| a.edit_phase() == Some(EditPhase::Commit))
        .count();
    assert!(
        commits <= 1,
        "tap-to-stop must emit <= 1 commit, got {commits}"
    );
    scene.settle(240);
    let stopped_after = scene.translate_x("track");
    assert!(
        (stopped_after - stopped_before).abs() < 1.5,
        "tap-to-stop must hold in place: before={stopped_before}, after={stopped_after}"
    );
    let expected_nearest = ((-stopped_after / 200.0).round() as i64 + 1).clamp(1, 4);
    assert_eq!(
        scene.page("car"),
        expected_nearest,
        "accepted page must match stopped coast position {stopped_after}"
    );
}

#[test]
fn p1_8_initial_short_content_degrades_loop_and_republishes_scalar_outputs() {
    let source = r#"@fret(1)
export component Main() {
    col(w: 400px, h: 160px) {
        carousel &car(key: "car", w: 400px, h: 120px, loop: true) {
            frame(key: "vp", w: 400px, h: 80px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                row(key: "track", w: 400px, h: 80px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(w: 100px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                    row(w: 100px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                }
            }
            button(key: "prev", w: 24px, h: 24px) @wire(headless::Carousel::Previous) as part previous
            button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
        }
        row(key: "ext_prev", disabled: !&car.can_prev)
        row(key: "ext_next", disabled: !&car.can_next)
    }
}
"#;
    let scene = Scene::new(source);
    assert_eq!(scene.attr("car", "data-loop"), Some("false"));
    assert_eq!(scene.attr("car", "data-can-prev"), Some("false"));
    assert_eq!(scene.attr("car", "data-can-next"), Some("true"));
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("prev"))
            .contains(PseudoState::DISABLED)
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("ext_prev"), "disabled"),
        Some(UiValue::Bool(true)),
        "initial !can_loop measurement must republish &car.can_prev = false"
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("ext_next"), "disabled"),
        Some(UiValue::Bool(false))
    );
}

#[test]
fn p1_9_zero_scroll_range_thumbs_and_duplicate_snap_offsets() {
    // 1. All 5 thumbnails fit in viewport (5*84 + 4*8 = 452dp inside 468dp viewport) -> zero scroll range!
    let thumbs_src = r#"@fret(1)
import { CarouselRoot, CarouselContent, CarouselThumb } from "@fret_ui/app"

export component Main() {
    state page: Int = 3
    col(w: 500dp, pad: 16dp) {
        CarouselRoot(
            key: "thumb_car",
            page <=> page,
            contain_scroll: true,
            drag_free: true,
            gap: 8dp,
        ) {
            CarouselContent(key: "vp") {
                for i in [1, 2, 3, 4, 5] key i {
                    CarouselThumb(key: f"t_{i}", label: f"Thumb {i}") {
                        text(f"T{i}", selectable: false)
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::from_app_source(thumbs_src, [540.0, 200.0]);
    assert_eq!(scene.page("thumb_car"), 3);
    let start = scene.center("vp");
    // Drag left: must NOT jump page to 5!
    scene.drag_x(start, -60.0, 4, 16);
    scene.settle(240);
    assert_eq!(
        scene.page("thumb_car"),
        3,
        "dragging zero-range thumbnail strip left must not jump page to last"
    );
    // Drag right: must NOT jump page to 1!
    scene.drag_x(start, 60.0, 4, 16);
    scene.settle(240);
    assert_eq!(
        scene.page("thumb_car"),
        3,
        "dragging zero-range thumbnail strip right must not jump page to first"
    );
    // Direct thumb click STILL works!
    scene.click("t_5");
    assert_eq!(scene.page("thumb_car"), 5);
    scene.click("t_2");
    assert_eq!(scene.page("thumb_car"), 2);

    // 2. Partial duplicate clamped snap offsets (center-aligned narrow slides with contain_scroll: true)
    // Viewport=300, 5 slides of 100px = 500px total -> min=-200, max=0.
    // Raw centered snaps: +100 (clamped 0), 0 (0), -100 (-100), -200 (-200), -300 (clamped -200).
    // Slides 1 & 2 share snap=0; slides 4 & 5 share snap=-200!
    let dup_src = r#"@fret(1)
export component Main() {
    carousel(
        key: "car",
        w: 300px,
        h: 120px,
        default_page: 2,
        snap_align: .center,
        contain_scroll: true,
        drag_free: true,
    ) {
        frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 100px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 100px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 100px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 100px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 100px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    let mut dup = Scene::new(dup_src);
    assert_eq!(dup.page("car"), 2);
    let start = dup.center("vp");
    // Small rightward overscroll at snap=0 rebounds to 0 -> tie between page 1 & page 2 favors current page 2!
    dup.drag_x(start, 30.0, 3, 16);
    dup.settle(240);
    assert_eq!(
        dup.page("car"),
        2,
        "nearest_snap tie at duplicate clamped offset must keep current page 2"
    );
}

#[test]
fn rubber_band_overscroll_regrab_and_max_response_rebound_bounds() {
    let make = |view_w: f32, response: f32| {
        format!(
            r#"@fret(1)
export component Main() {{
    carousel(key: "car", w: {view_w}px, h: 100px, spring_response: {response}) {{
        frame(key: "vp", w: {view_w}px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {{
            row(key: "track", w: {view_w}px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {{
                row(key: "s1", w: {view_w}px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: {view_w}px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }}
        }}
    }}
}}"#
        )
    };

    // 1. Standard overscroll + mid-rebound re-grab must move forward (no double rubber-band backward jump!).
    let mut scene = Scene::new(&make(300.0, 0.34));
    let start = scene.center("vp");
    scene.sample_time(0);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    scene.sample_time(16);
    scene.send(PointerPhase::Move([40.0, 0.0]).at(PointerId::Mouse, [start[0] + 40.0, start[1]]));
    scene.sample_time(32);
    scene.send(PointerPhase::Move([160.0, 0.0]).at(PointerId::Mouse, [start[0] + 200.0, start[1]]));
    let overscroll = scene.translate_x("track");
    assert!(
        overscroll > 10.0 && overscroll < 105.0,
        "overscroll={overscroll}"
    );

    // Release to start rebound, step 1 frame, then re-grab and continue moving right!
    scene.send(
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [start[0] + 200.0, start[1]]),
    );
    scene.step_ms(16);
    let caught_pos = scene.translate_x("track");
    assert!(
        caught_pos > 15.0,
        "expected still overscrolled, got {caught_pos}"
    );
    let regrab = scene.center("vp");
    scene.sample_time(scene.time_ms);
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, regrab));
    scene.sample_time(scene.time_ms + 16);
    scene.send(PointerPhase::Move([24.0, 0.0]).at(PointerId::Mouse, [regrab[0] + 24.0, regrab[1]]));
    let after_regrab_move = scene.translate_x("track");
    assert!(
        after_regrab_move > caught_pos,
        "re-grabbing during rebound and dragging right must NOT jump backward: caught={caught_pos}, after={after_regrab_move}"
    );
    scene.send(
        PointerPhase::Up(PointerButton::Primary)
            .at(PointerId::Mouse, [regrab[0] + 24.0, regrab[1]]),
    );
    scene.settle(240);
    assert!((scene.translate_x("track") - 0.0).abs() < 0.2);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // 2. P2-4 max-response overshoot check: 200px viewport (band_limit = 70px), spring_response = 1.5,
    // fast +200px rightward drag in 16ms -> rebound must NEVER exceed band_limit = 70px!
    let mut slow = Scene::new(&make(200.0, 1.5));
    let start = slow.center("vp");
    slow.sample_time(0);
    slow.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    slow.sample_time(16);
    slow.send(PointerPhase::Move([200.0, 0.0]).at(PointerId::Mouse, [start[0] + 200.0, start[1]]));
    slow.send(
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [start[0] + 200.0, start[1]]),
    );
    let mut peak = slow.translate_x("track");
    for _ in 0..300 {
        if slow.wake() != WakeDemand::ContinuousFrame {
            break;
        }
        slow.step_ms(16);
        peak = peak.max(slow.translate_x("track"));
    }
    assert_eq!(slow.wake(), WakeDemand::Parked);
    assert!(
        peak <= 70.1,
        "overscroll rebound with spring_response=1.5 exceeded band_limit 70px: peak={peak}"
    );
}

#[test]
fn drag_free_skip_snaps_hold_velocity_reset_and_controlled_receipts() {
    let make = |extra: &str| {
        format!(
            r#"@fret(1)
export component Main() {{
    carousel(key: "car", w: 200px, h: 100px, {extra}) {{
        frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {{
            row(key: "track", w: 200px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {{
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }}
        }}
    }}
}}"#
        )
    };

    // 1. drag_free coasts freely off-grid.
    let mut free = Scene::new(&make("drag_free: true"));
    let start = free.center("vp");
    free.drag_x(start, -60.0, 4, 16);
    free.settle(240);
    let free_pos = free.translate_x("track");
    let nearest_grid = (free_pos / -200.0).round() * -200.0;
    assert!(free_pos < -70.0 && (free_pos - nearest_grid).abs() > 20.0);

    // 2. drag_free + drag_free_snap snaps to grid.
    let mut snapped = Scene::new(&make("drag_free: true, drag_free_snap: true"));
    let start = snapped.center("vp");
    snapped.drag_x(start, -160.0, 4, 10);
    snapped.settle(240);
    let snap_pos = snapped.translate_x("track");
    let nearest_multiple = (snap_pos / -200.0).round() * -200.0;
    assert!((snap_pos - nearest_multiple).abs() < 0.5 && snap_pos <= -400.0);

    // 3. skip_snaps advances multiple pages on fast flick.
    let mut skip = Scene::new(&make("skip_snaps: true"));
    let start = skip.center("vp");
    skip.drag_x(start, -160.0, 4, 10);
    skip.settle(240);
    assert!(skip.page("car") >= 3);

    // 4. P2-3: fast move (-32px), hold 400ms, micro-move (-1px), release -> stale flick velocity is cleared!
    for extra in ["drag_free: true", "skip_snaps: true"] {
        let mut hold = Scene::new(&make(extra));
        let start = hold.center("vp");
        hold.sample_time(0);
        hold.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        hold.sample_time(16);
        hold.send(
            PointerPhase::Move([-32.0, 0.0]).at(PointerId::Mouse, [start[0] - 32.0, start[1]]),
        );
        // Pause 400ms (> 170ms hold timeout and > 250ms DragSpring max sample dt), then micro-move -1px.
        hold.sample_time(416);
        hold.send(
            PointerPhase::Move([-1.0, 0.0]).at(PointerId::Mouse, [start[0] - 33.0, start[1]]),
        );
        hold.sample_time(420);
        hold.send(
            PointerPhase::Up(PointerButton::Primary)
                .at(PointerId::Mouse, [start[0] - 33.0, start[1]]),
        );
        hold.settle(240);
        let pos = hold.translate_x("track");
        assert!(
            pos > -60.0,
            "{extra}: long pause + micro-move must NOT inherit stale flick velocity; pos={pos}, page={}",
            hold.page("car")
        );
        assert_eq!(hold.page("car"), 1, "{extra}: must stay on page 1");
    }

    // 5. Controlled rejection rebounds smoothly back to accepted page; delayed acceptance settles cleanly.
    let controlled_src = r#"@fret(1)
extern page: Int = "host.page"
action page_request(Int)
export component Main() {
    carousel(key: "car", w: 200px, h: 100px, page: page) {
        on change(v) => emit page_request(v)
        frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 200px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let host_page = store.path("host.page");
    let _ = store.set(host_page, 1_i64.into());
    let mut ctrl = Scene::new_with_store(controlled_src, store);
    let car_id = ctrl.base.control(ctrl.node("car")).unwrap();
    let start = ctrl.center("vp");
    ctrl.drag_x(start, -90.0, 4, 16);
    let edit = ctrl.base.state(car_id).unwrap().edit_key().unwrap();
    // Delayed receipt: before host acknowledges, accepted page is still 1.
    assert_eq!(ctrl.page("car"), 1);
    // Reject the controlled edit -> track must rebound back to page 1 (0px)!
    assert!(ctrl.base.acknowledge_write(
        &mut ctrl.tree,
        &mut ctrl.store,
        edit,
        WriteOutcome::Rejected(fret_base::WriteRejection::new(
            "rejected".into(),
            "denied".into()
        )),
    ));
    ctrl.base
        .flush(&mut ctrl.tree, &mut ctrl.store, &mut ctrl.mount)
        .unwrap();
    ctrl.settle(240);
    assert_eq!(ctrl.page("car"), 1);
    assert!(
        (ctrl.translate_x("track") - 0.0).abs() < 0.5,
        "rejected controlled drag must rebound back to 0px, got {}",
        ctrl.translate_x("track")
    );

    // Now drag again and accept with a delayed host receipt!
    ctrl.drag_x(start, -90.0, 4, 16);
    let edit2 = ctrl.base.state(car_id).unwrap().edit_key().unwrap();
    ctrl.step_ms(16);
    let _ = ctrl.store.set(host_page, 2_i64.into());
    assert!(ctrl.base.acknowledge_write(
        &mut ctrl.tree,
        &mut ctrl.store,
        edit2,
        WriteOutcome::Accepted {
            canonical: 2_i64.into(),
            revision: 2,
        },
    ));
    ctrl.base
        .flush(&mut ctrl.tree, &mut ctrl.store, &mut ctrl.mount)
        .unwrap();
    ctrl.settle(240);
    assert_eq!(ctrl.page("car"), 2);
    assert!((ctrl.translate_x("track") - -200.0).abs() < 0.5);
}

#[test]
fn align_modes_and_contain_scroll_with_truly_variable_width_items_and_gap() {
    // Truly variable slide widths [180, 120, 240, 150, 200] + gap 12px inside 300px viewport!
    // Slide intervals:
    // s1: [0, 180]     (mid=90)
    // s2: [192, 312]   (mid=252)
    // s3: [324, 564]   (mid=444)
    // s4: [576, 726]   (mid=651)
    // s5: [738, 938]   (mid=838)
    // Total span = 938px -> contain_scroll bounds: min = 300 - 938 = -638, max = 0.
    let make = |align: &str, contain: bool| {
        format!(
            r#"@fret(1)
export component Main() {{
    carousel(key: "car", w: 300px, h: 140px, snap_align: .{align}, contain_scroll: {contain}) {{
        frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {{
            row(key: "track", w: 300px, h: 100px, gap: 12px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {{
                row(key: "s1", w: 180px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: 120px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s3", w: 240px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s4", w: 150px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s5", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            }}
        }}
        button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
    }}
}}"#
        )
    };

    // Uncontained slide 1 (w=180 in 300): start=0, center=150-90=+60, end=300-180=+120.
    for (align, expected) in [("start", 0.0_f32), ("center", 60.0), ("end", 120.0)] {
        let mut scene = Scene::new(&make(align, false));
        assert_eq!(scene.attr("car", "data-align"), Some(align));
        assert!(
            (scene.translate_x("track") - expected).abs() < 0.5,
            "align={align}: expected {expected}, got {}",
            scene.translate_x("track")
        );
    }

    // Contained align: .center across all 5 variable-width slides:
    // p1: +60 -> clamped 0.0
    // p2: 150 - 252 = -102.0
    // p3: 150 - 444 = -294.0
    // p4: 150 - 651 = -501.0
    // p5: 150 - 838 = -688.0 -> clamped -638.0
    let mut contained = Scene::new(&make("center", true));
    let expected = [0.0_f32, -102.0, -294.0, -501.0, -638.0];
    for (idx, &exp) in expected.iter().enumerate() {
        if idx > 0 {
            contained.click("next");
            contained.settle(240);
        }
        let got = contained.translate_x("track");
        assert!(
            (got - exp).abs() < 0.5,
            "page {}: expected {exp}, got {got}",
            idx + 1
        );
    }
}

#[test]
fn seamless_infinite_loop_seam_velocity_continuity_and_boundary_hit_testing() {
    // 1. Boundary slide hit-testing & wrapping on 4x200px in 400px viewport.
    let source = r#"@fret(1)
action slide1_clicked()
action slide4_clicked()
export component Main() {
    carousel(key: "car", w: 400px, h: 140px, loop: true, snap_align: .center) {
        col(w: 400px, h: 140px, gap: 8px) {
            frame(key: "vp", w: 400px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                row(key: "track", w: 400px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(key: "s1", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide {
                        button(key: "s1_btn", w: 180px, h: 80px) {
                            on click => emit slide1_clicked()
                        }
                    }
                    row(key: "s2", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s3", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    row(key: "s4", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide {
                        button(key: "s4_btn", w: 180px, h: 80px) {
                            on click => emit slide4_clicked()
                        }
                    }
                }
            }
            row(w: 400px, h: 24px, gap: 8px) {
                button(key: "prev", w: 24px, h: 24px) @wire(headless::Carousel::Previous) as part previous
                button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source);
    assert_eq!(scene.attr("car", "data-loop"), Some("true"));
    assert!((scene.translate_x("track") - 100.0).abs() < 0.5);
    assert!((scene.translate_x("s4") - -800.0).abs() < 0.5);
    assert!(
        scene
            .tree
            .motion_sample_leased(scene.node("s4"), MotionProperty::TranslateX),
        "boundary slide s4 lease must be acquired"
    );

    scene.click("prev");
    assert_eq!(scene.page("car"), 4);
    scene.settle(240);
    let vp = scene.tree.content_bounds(scene.node("vp")).unwrap();
    let s4_vis = scene.tree.visual_bounds(scene.node("s4")).unwrap();
    let s1_vis = scene.tree.visual_bounds(scene.node("s1")).unwrap();
    assert!((s4_vis.x - (vp.x + 100.0)).abs() < 1.0);
    assert!((s1_vis.x - (vp.x + 300.0)).abs() < 1.0);
    let s4_actions = scene.click_and_take_actions(scene.center("s4_btn"));
    assert!(matches!(
        s4_actions.as_slice(),
        [UiAction::Trigger { action, .. }]
            if scene.store.action_interner().resolve(*action) == Some("slide4_clicked")
    ));
    let s1_actions = scene.click_and_take_actions([vp.x + 340.0, vp.y + 40.0]);
    assert!(matches!(
        s1_actions.as_slice(),
        [UiAction::Trigger { action, .. }]
            if scene.store.action_interner().resolve(*action) == Some("slide1_clicked")
    ));

    // 2. P2-2: 3x400px slides, loop: true, spring_response: 0.08 -> click Previous from page 1.
    // Peak velocity crosses 6395 px/s across the +200px wrap boundary; must stay continuous (no 4000 px/s clamp!).
    let fast_loop = r#"@fret(1)
export component Main() {
    carousel(key: "car", w: 400px, h: 140px, loop: true, spring_response: 0.08) {
        frame(key: "vp", w: 400px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 400px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(key: "s1", w: 400px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: 400px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s3", w: 400px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            }
        }
        button(key: "prev", w: 24px, h: 24px) @wire(headless::Carousel::Previous) as part previous
    }
}
"#;
    let mut fast = Scene::new(fast_loop);
    fast.click("prev");
    assert_eq!(fast.page("car"), 3);
    // Track unwrapped visual position frame-by-frame at 16ms and compare against exact analytical spring!
    let mut expected_rel = fret_core::behaviors::SpringState {
        pos: -400.0,
        vel: 0.0,
        target: 0.0,
    };
    let mut saw_wrap = false;
    let mut prev_raw = fast.translate_x("track");
    let mut unwrapped = prev_raw;
    for frame in 1..=20 {
        if fast.wake() != WakeDemand::ContinuousFrame {
            break;
        }
        fast.step_ms(16);
        expected_rel.advance(0.016, 0.08, 1.0);
        let raw = fast.translate_x("track");
        let mut step_delta = raw - prev_raw;
        if step_delta < -600.0 {
            step_delta += 1200.0;
            saw_wrap = true;
        }
        unwrapped += step_delta;
        prev_raw = raw;
        let expected_unwrapped = 400.0 + expected_rel.pos;
        assert!(
            (unwrapped - expected_unwrapped).abs() < 0.25,
            "frame {frame}: velocity clamped or discontinuity across loop seam! unwrapped={unwrapped}, expected={expected_unwrapped}"
        );
    }
    assert!(saw_wrap, "test must cross the +200px modular loop seam");
    fast.settle(120);
    assert!((fast.translate_x("track") - -800.0).abs() < 0.5);
}

#[test]
fn p2_5_and_p2_6_motion_lease_recovery_and_zero_size_viewport_axis_switch() {
    // 1. P2-5: competing MotionSampleLease on track -> carousel degrades cleanly and recovers immediately on release!
    let lease_src = r#"@fret(1)
export component Main() {
    carousel(key: "car", w: 400px, h: 140px, loop: true, snap_align: .center) {
        frame(key: "vp", w: 400px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 400px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(key: "s1", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s3", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s4", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            }
        }
        button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let blueprint = parse_blueprint(lease_src).unwrap();
    let mut mount = base
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    let track = find_by_key(&tree, &store, &mount, mount.root(), "track").unwrap();
    let s4 = find_by_key(&tree, &store, &mount, mount.root(), "s4").unwrap();
    // Steal both track and s4 TranslateX leases BEFORE initial layout!
    let competing_track = tree
        .lease_motion_sample(track, MotionProperty::TranslateX)
        .expect("pre-lease track");
    let competing_s4 = tree
        .lease_motion_sample(s4, MotionProperty::TranslateX)
        .expect("pre-lease s4");

    tree.layout(LayoutPass::new(ViewportMetrics::new([600.0, 400.0])));
    base.sync_layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    // Because track lease was held externally (applied offset=0) and s4 could not shift,
    // s4 [600, 800] is NOT in viewport [0, 400] -> data-in-view MUST be false!
    assert_eq!(tree.state_attr(s4, "data-in-view"), Some("false"));

    // Release both competing leases; next sync_layout MUST recover and write +100 and -800 immediately
    // WITHOUT any page or geometry change!
    assert!(tree.release_motion_sample(competing_track));
    assert!(tree.release_motion_sample(competing_s4));
    base.sync_layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let recovered_track = tree
        .motion_sample(track, MotionProperty::TranslateX)
        .unwrap()[0];
    let recovered_s4 = tree.motion_sample(s4, MotionProperty::TranslateX).unwrap()[0];
    assert!(
        (recovered_track - 100.0).abs() < 0.5,
        "track lease recovery must immediately write +100px, got {recovered_track}"
    );
    assert!(
        (recovered_s4 - -800.0).abs() < 0.5,
        "boundary slide s4 lease recovery must shift -800px, got {recovered_s4}"
    );
    assert_eq!(tree.state_attr(s4, "data-in-view"), Some("true"));

    // 2. P2-6: collapse viewport to 0x0 while switching orientation horizontal -> vertical.
    let collapse_src = r#"@fret(1)
extern collapsed: Bool
extern vertical: Bool
export component Main() {
    carousel(
        key: "car",
        w: 400px,
        h: 140px,
        loop: true,
        snap_align: .center,
        orientation: vertical ? .vertical : .horizontal,
    ) {
        frame(
            key: "vp",
            w: collapsed ? 0px : 400px,
            h: collapsed ? 0px : 100px,
            overflow: .clip,
        ) @wire(headless::Carousel::Viewport) as part viewport {
            flow(
                key: "track",
                dir: vertical ? .col : .row,
                wrap: false,
                w: 400px,
                h: 100px,
            ) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(key: "s1", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s3", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                row(key: "s4", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let col_path = store.path("collapsed");
    let vert_path = store.path("vertical");
    let _ = store.set(col_path, false.into());
    let _ = store.set(vert_path, false.into());
    let mut col_scene = Scene::new_with_store(collapse_src, store);
    assert!(
        col_scene
            .tree
            .motion_sample_leased(col_scene.node("track"), MotionProperty::TranslateX)
    );
    assert!(
        col_scene
            .tree
            .motion_sample_leased(col_scene.node("s4"), MotionProperty::TranslateX)
    );

    // Collapse to 0px AND flip to vertical in one update -> old horizontal leases must be released!
    let _ = col_scene.store.set(col_path, true.into());
    let _ = col_scene.store.set(vert_path, true.into());
    col_scene.layout();
    assert!(
        !col_scene
            .tree
            .motion_sample_leased(col_scene.node("track"), MotionProperty::TranslateX),
        "collapsed viewport must release stale horizontal track lease"
    );
    assert!(
        !col_scene
            .tree
            .motion_sample_leased(col_scene.node("s4"), MotionProperty::TranslateX),
        "collapsed viewport must release stale horizontal boundary loop lease"
    );
    assert_eq!(col_scene.wake(), WakeDemand::Parked);

    // Re-expand -> cleanly initializes vertical track lease!
    let _ = col_scene.store.set(col_path, false.into());
    col_scene.layout();
    assert!(
        col_scene
            .tree
            .motion_sample_leased(col_scene.node("track"), MotionProperty::TranslateY)
    );
}

#[test]
fn p2_7_motion_timer_quota_exhaustion_snaps_instead_of_stalling() {
    let source = r#"@fret(1)
export component Main() {
    col(w: 320px, h: 240px) {
        carousel(key: "car", w: 300px, h: 140px) {
            col(w: 300px, h: 140px, gap: 4px) {
                frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                    row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                        row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                        row(w: 300px, h: 100px) @wire(headless::Carousel::Slide) as part slide
                    }
                }
                button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
            }
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let namespace = MountId("mod.quota".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.limits.max_timers = 1;
    let mut mount = BlueprintDraft::new(parse_blueprint(source).unwrap())
        .mount_with_tags(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| {
                options.namespace = Some(namespace);
                options.track_changes = true;
                options.environment = EnvironmentScope::Shared(surface);
            }),
            &policy,
            CONTROL_TAGS,
        )
        .unwrap();
    tree.append_child(surface, mount.root()).unwrap();
    base.attach(&mut tree, &mut store, &mount).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    base.sync_layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let next = find_by_key(&tree, &store, &mount, mount.root(), "next").unwrap();
    let car = find_by_key(&tree, &store, &mount, mount.root(), "car").unwrap();
    let track = find_by_key(&tree, &store, &mount, mount.root(), "track").unwrap();

    // Exhaust the single mount timer slot and prove quota is full!
    let _held_timer = tree
        .reserve_mount_timer(car)
        .expect("reserve single mount timer")
        .expect("sandboxed mount produces reservation");
    assert!(
        tree.reserve_mount_timer(car).is_err(),
        "mount timer quota must be exhausted before triggering carousel navigation"
    );

    // Now navigate carousel via Next -> schedule_motion fails, so carousel MUST snap immediately to -300px!
    let nb = tree.visual_bounds(next).unwrap();
    let np = [nb.x + nb.width * 0.5, nb.y + nb.height * 0.5];
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, np),
        Default::default(),
    );
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, np),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    assert_eq!(tree.state_attr(car, "data-settling"), Some("false"));
    let tx = tree
        .motion_sample(track, MotionProperty::TranslateX)
        .unwrap()[0];
    assert!(
        (tx - -300.0).abs() < 0.5,
        "timer quota exhaustion must snap track to -300px instead of stalling mid-flight, got {tx}"
    );
}

#[test]
fn p2_8_and_p2_9_single_flush_dynamic_config_and_candidate_writability_parity() {
    // 1. P2-8: changing slides_per_page, slides_per_move, loop updates outputs in ONE flush!
    let dyn_cfg = r#"@fret(1)
extern per_page: Int
extern per_move: Int
extern looping: Bool
extern disabled_flag: Bool
export component Main() {
    col(w: 400px, h: 160px) {
        carousel &car(
            key: "car",
            slides_per_page: per_page,
            slides_per_move: per_move,
            loop: looping,
            disabled: disabled_flag,
        ) {
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        text(f"{&car.page_count}", key: "out_pages")
        row(key: "out_prev", disabled: !&car.can_prev)
        row(key: "out_next", disabled: !&car.can_next)
    }
}
"#;
    let mut store = DataStore::new();
    let pp = store.path("per_page");
    let pm = store.path("per_move");
    let lp = store.path("looping");
    let dis = store.path("disabled_flag");
    let _ = store.set(pp, 1_i64.into());
    let _ = store.set(pm, 1_i64.into());
    let _ = store.set(lp, false.into());
    let _ = store.set(dis, false.into());
    let mut scene = Scene::new_with_store(dyn_cfg, store);
    assert_eq!(
        scene
            .tree
            .text_content(scene.node("out_pages"))
            .unwrap()
            .as_str(),
        "4"
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_prev"), "disabled"),
        Some(UiValue::Bool(true))
    );

    // Mutate per_page=2, per_move=2, loop=true -> execute ONLY ONE flush!
    let _ = scene.store.set(pp, 2_i64.into());
    let _ = scene.store.set(pm, 2_i64.into());
    let _ = scene.store.set(lp, true.into());
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    assert_eq!(
        scene
            .tree
            .text_content(scene.node("out_pages"))
            .unwrap()
            .as_str(),
        "2",
        "page_count must update in a single flush without lagging"
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_prev"), "disabled"),
        Some(UiValue::Bool(false)),
        "can_prev must update in a single flush when loop turns on"
    );

    // Toggle disabled=true -> single flush disables both live & output can_prev/can_next!
    let _ = scene.store.set(dis, true.into());
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    assert_eq!(scene.attr("car", "data-can-prev"), Some("false"));
    assert_eq!(scene.attr("car", "data-can-next"), Some("false"));
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_prev"), "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(
        scene
            .mount
            .active_prop(&scene.store, scene.node("out_next"), "disabled"),
        Some(UiValue::Bool(true))
    );

    // 2. P2-9: initial mount with one-way `page: ext_page` (no `on change` handler) -> candidate & live BOTH report can_next=false!
    let one_way_src = r#"@fret(1)
extern ext_page: Int
export component Main() {
    col(w: 300px, h: 120px) {
        carousel &car(key: "car", page: ext_page) {
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        row(key: "out_next", disabled: !&car.can_next)
    }
}
"#;
    let mut store = DataStore::new();
    let ep = store.path("ext_page");
    let _ = store.set(ep, 1_i64.into());
    let ro_scene = Scene::new_with_store(one_way_src, store);
    assert_eq!(ro_scene.attr("car", "data-can-next"), Some("false"));
    assert_eq!(
        ro_scene
            .mount
            .active_prop(&ro_scene.store, ro_scene.node("out_next"), "disabled"),
        Some(UiValue::Bool(true)),
        "initial one-way controlled carousel without handler must publish can_next=false"
    );

    // 3. P2-9: identity-preserving reload switching writable carousel to read_only: true!
    let writable_src = r#"@fret(1)
export component Main() {
    col(w: 300px, h: 120px) {
        carousel &car(key: "car") {
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        row(key: "out_next", disabled: !&car.can_next)
    }
}
"#;
    let readonly_reload_src = r#"@fret(1)
export component Main() {
    col(w: 300px, h: 120px) {
        carousel &car(key: "car", read_only: true) {
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
        }
        row(key: "out_next", disabled: !&car.can_next)
    }
}
"#;
    let mut reload_scene = Scene::new(writable_src);
    assert_eq!(
        reload_scene.mount.active_prop(
            &reload_scene.store,
            reload_scene.node("out_next"),
            "disabled"
        ),
        Some(UiValue::Bool(false))
    );
    reload_scene
        .base
        .reload(
            &mut reload_scene.tree,
            &mut reload_scene.store,
            &mut reload_scene.mount,
            parse_blueprint(readonly_reload_src).unwrap(),
        )
        .unwrap();
    assert_eq!(reload_scene.attr("car", "data-can-next"), Some("false"));
    assert_eq!(
        reload_scene.mount.active_prop(
            &reload_scene.store,
            reload_scene.node("out_next"),
            "disabled"
        ),
        Some(UiValue::Bool(true)),
        "identity-preserving reload to read_only: true must immediately publish can_next=false"
    );
}

#[test]
fn p2_10_stop_on_last_pauses_auto_and_manual_and_resumes_with_loop() {
    let make = |loop_flag: bool| {
        format!(
            r#"@fret(1)
export component Main() {{
    col(w: 240px, h: 140px) {{
        carousel(key: "car", w: 200px, h: 100px, loop: {loop_flag}, autoplay: 100, stop_on_last: true) {{
            row(w: 200px, h: 60px) @wire(headless::Carousel::Slide) as part slide
            row(w: 200px, h: 60px) @wire(headless::Carousel::Slide) as part slide
            row(w: 200px, h: 60px) @wire(headless::Carousel::Slide) as part slide
            button(key: "toggle", w: 60px, h: 24px) @wire(headless::Carousel::AutoplayToggle) as part autoplay_toggle
            button(key: "d1", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            button(key: "d2", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
            button(key: "d3", w: 20px, h: 20px) @wire(headless::Carousel::Dot) as part dot
        }}
        button(key: "outside", w: 60px, h: 20px)
    }}
}}"#
        )
    };

    // 1. loop: true -> auto-advances to last page (3), pauses & parks; clicking toggle resumes and wraps to page 1!
    let mut scene = Scene::new(&make(true));
    let root = scene.mount.root();
    let outside = scene.node("outside");
    scene.step_ms(0);
    scene.step_ms(100);
    assert_eq!(scene.page("car"), 2);
    scene.step_ms(100);
    assert_eq!(scene.page("car"), 3);
    assert_eq!(scene.wake(), WakeDemand::Parked);
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("toggle"))
            .contains(PseudoState::CHECKED),
        "stop_on_last must mark toggle paused at last page"
    );

    // Click toggle to resume, move focus/hover outside so carousel isn't temporarily paused.
    scene.click("toggle");
    assert!(scene.tree.set_focus_in(root, outside));
    scene.send(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: scene.center("outside"),
        delta: [0.0, 0.0],
    });
    assert!(
        !scene
            .tree
            .pseudo_state(scene.node("toggle"))
            .contains(PseudoState::CHECKED)
    );
    assert!(
        matches!(scene.wake(), WakeDemand::OneShotDeadline { .. }),
        "resuming at last page with loop: true must schedule next autoplay deadline, got {:?}",
        scene.wake()
    );
    scene.step_ms(100);
    assert_eq!(
        scene.page("car"),
        1,
        "resumed autoplay from last page must wrap to page 1"
    );
    assert!(matches!(scene.wake(), WakeDemand::OneShotDeadline { .. }));

    // 2. Manual navigation to last page also pauses cleanly, and resume wraps again.
    scene.click("d3");
    assert!(scene.tree.set_focus_in(root, outside));
    scene.send(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: scene.center("outside"),
        delta: [0.0, 0.0],
    });
    assert_eq!(scene.page("car"), 3);
    assert_eq!(scene.wake(), WakeDemand::Parked);
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("toggle"))
            .contains(PseudoState::CHECKED)
    );

    // 3. loop: false -> at last page, toggle is disabled/paused and cannot schedule dead timer.
    let mut non_loop = Scene::new(&make(false));
    non_loop.step_ms(0);
    non_loop.step_ms(100);
    non_loop.step_ms(100);
    assert_eq!(non_loop.page("car"), 3);
    assert_eq!(non_loop.wake(), WakeDemand::Parked);
    assert!(
        non_loop
            .tree
            .pseudo_state(non_loop.node("toggle"))
            .contains(PseudoState::DISABLED)
    );
    non_loop.click("toggle");
    assert_eq!(non_loop.wake(), WakeDemand::Parked);
}

#[test]
fn stop_on_interaction_reduced_motion_and_rtl() {
    let stop_interaction = r#"@fret(1)
export component Main() {
    carousel(key: "car", w: 200px, h: 120px, loop: true, autoplay: 100, stop_on_interaction: true) {
        frame(key: "vp", w: 200px, h: 80px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 200px, h: 80px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 200px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 80px) @wire(headless::Carousel::Slide) as part slide
            }
        }
        button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
    }
}
"#;
    let mut scene = Scene::new(stop_interaction);
    let car_id = scene.base.control(scene.node("car")).unwrap();
    scene.step_ms(0);
    assert!(matches!(scene.wake(), WakeDemand::OneShotDeadline { .. }));
    scene.click("next");
    assert_eq!(scene.base.carousel_autoplay_paused(car_id), Some(true));
    scene.settle(240);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // reduced_motion snaps track instantly and parks autoplay.
    let mut reduced = Scene::new(stop_interaction);
    reduced.tree.set_reduced_motion(true);
    reduced.step_ms(0);
    assert_eq!(reduced.wake(), WakeDemand::Parked);
    reduced.click("next");
    assert_eq!(reduced.page("car"), 2);
    assert_eq!(reduced.attr("car", "data-settling"), Some("false"));
    assert_eq!(reduced.wake(), WakeDemand::Parked);
    assert!((reduced.translate_x("track") - -200.0).abs() < 0.5);

    // RTL horizontal alignment and drag direction.
    let rtl_source = r#"@fret(1)
export component Main() {
    col(w: 300px, h: 140px, direction: .rtl) {
        carousel(key: "car", w: 300px, h: 140px, direction: .rtl, focus_mode: .all) {
            frame(key: "vp", w: 300px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                row(key: "track", w: 300px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                    row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                    row(w: 300px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                }
            }
        }
    }
}
"#;
    let mut rtl = Scene::new(rtl_source);
    assert!((rtl.translate_x("track") - 0.0).abs() < 0.5);
    let start = rtl.center("vp");
    rtl.drag_x(start, 90.0, 4, 16);
    assert_eq!(rtl.page("car"), 2);
    rtl.settle(240);
    assert!((rtl.translate_x("track") - 300.0).abs() < 0.5);
    assert!(rtl.tree.set_focus_in(rtl.mount.root(), rtl.node("car")));
    rtl.key(KeyCode::Arrow(fret_core::NavDirection::Right));
    assert_eq!(rtl.page("car"), 1);
}

#[test]
fn p2_11_p2_12_p2_13_compound_primitives_thumbs_a11y_coarse_and_2x_vertical_story() {
    // 1. Two-carousel sync + default distinct CarouselDot a11y labels + explicit label override +
    //    grouped & overlapping CarouselThumb visibility + coarse pointer >= 44dp hit height!
    let source = r#"@fret(1)
import {
    CarouselRoot,
    CarouselContent,
    CarouselItem,
    CarouselPrevious,
    CarouselNext,
    CarouselDots,
    CarouselDot,
    CarouselStatus,
    CarouselAutoplayToggle,
    CarouselThumb,
} from "@fret_ui/app"

export component Main() {
    state page: Int = 1
    state grouped_page: Int = 1
    state overlap_page: Int = 1
    col(w: 520dp, pad: 16dp, gap: 12dp) {
        CarouselRoot(key: "main_car", page <=> page, autoplay: 4000.0, label: "Hero gallery") {
            CarouselContent(key: "main_vp") {
                for i in [1, 2, 3, 4, 5] key i {
                    CarouselItem(key: f"hero_{i}", h: 80dp, label: f"Hero {i}") {
                        text(f"Slide {i}", selectable: false)
                    }
                }
            }
            row(w: 100%, gap: 8dp, align_y: .center) {
                CarouselPrevious(key: "prev_btn")
                CarouselStatus(key: "status_txt")
                CarouselNext(key: "next_btn")
                CarouselDots() {
                    CarouselDot(key: "dot_auto_1")
                    CarouselDot(key: "dot_auto_2")
                    CarouselDot(key: "dot_explicit", label: "Custom third")
                    CarouselDot(key: "dot_indexed", index: 4)
                    CarouselDot(key: "dot_auto_5")
                }
                CarouselAutoplayToggle(key: "auto_btn")
            }
        }
        CarouselRoot(
            key: "thumb_car",
            page <=> page,
            contain_scroll: true,
            drag_free: true,
            gap: 8dp,
            label: "Thumbnails",
        ) {
            CarouselContent() {
                for i in [1, 2, 3, 4, 5] key i {
                    CarouselThumb(key: f"thumb_{i}", label: f"Thumb {i}") {
                        text(f"T{i}", font_size: 10dp, selectable: false)
                    }
                }
            }
        }
        CarouselRoot(
            key: "grouped_thumb_car",
            page <=> grouped_page,
            slides_per_page: 2,
            gap: 8dp,
        ) {
            CarouselContent() {
                for i in [1, 2, 3, 4, 5] key i {
                    CarouselThumb(key: f"gthumb_{i}") {
                        text(f"G{i}", font_size: 10dp, selectable: false)
                    }
                }
            }
        }
        CarouselRoot(
            key: "overlap_thumb_car",
            page <=> overlap_page,
            slides_per_page: 2,
            slides_per_move: 1,
            gap: 8dp,
        ) {
            CarouselContent() {
                for i in [1, 2, 3, 4, 5] key i {
                    CarouselThumb(key: f"othumb_{i}") {
                        text(f"O{i}", font_size: 10dp, selectable: false)
                    }
                }
            }
        }
    }
}
"#;
    let coarse_env = SurfaceEnvironment::new(ViewportMetrics::new([600.0, 900.0]), 1.0, 1.0)
        .with(|env| env.pointer_coarse = true);
    let mut scene = Scene::from_app_source_env(source, coarse_env);

    // P2-12: Default CarouselDots have distinct numbered a11y labels while honoring explicit label!
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.node("dot_auto_1"))
            .unwrap()
            .label
            .as_deref(),
        Some("Page 1")
    );
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.node("dot_auto_2"))
            .unwrap()
            .label
            .as_deref(),
        Some("Page 2")
    );
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.node("dot_explicit"))
            .unwrap()
            .label
            .as_deref(),
        Some("Custom third")
    );
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.node("dot_indexed"))
            .unwrap()
            .label
            .as_deref(),
        Some("Page 4")
    );
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.node("dot_auto_5"))
            .unwrap()
            .label
            .as_deref(),
        Some("Page 5")
    );

    // P2-12: CarouselThumb real button has >= 44dp hit height under pointer_coarse even with 10dp text!
    let thumb_car_id = scene.base.control(scene.node("thumb_car")).unwrap();
    let thumb_buttons: Vec<_> = scene
        .base
        .state(thumb_car_id)
        .unwrap()
        .parts()
        .iter()
        .filter(|p| p.owner().part().0 == "carousel_thumb")
        .map(|p| p.node())
        .collect();
    assert_eq!(thumb_buttons.len(), 5);
    for &btn in &thumb_buttons {
        let bounds = scene.tree.visual_bounds(btn).unwrap();
        assert!(
            bounds.height >= 44.0,
            "coarse CarouselThumb button height must be >= 44dp, got {bounds:?}"
        );
        assert_eq!(
            scene.tree.semantic_node(btn).unwrap().role,
            SemanticsRole::Button
        );
    }

    // Two-carousel sync: clicking thumb 4 syncs BOTH carousels over shared state page!
    scene.click("thumb_4");
    assert_eq!(scene.page("thumb_car"), 4);
    assert_eq!(scene.page("main_car"), 4);
    assert_eq!(
        scene
            .tree
            .text_content(scene.node("status_txt"))
            .unwrap()
            .as_str(),
        "4 / 5"
    );

    // P2-11: Grouped (slides_per_page: 2) AND overlapping (slides_per_page: 2, slides_per_move: 1)
    // CarouselThumbs NEVER hide thumbs 4 and 5, and clicking thumb 5 navigates to the last page!
    for (car_key, expected_last) in [("grouped_thumb_car", 3_i64), ("overlap_thumb_car", 4_i64)] {
        let car_id = scene.base.control(scene.node(car_key)).unwrap();
        let btns: Vec<_> = scene
            .base
            .state(car_id)
            .unwrap()
            .parts()
            .iter()
            .filter(|p| p.owner().part().0 == "carousel_thumb")
            .map(|p| p.node())
            .collect();
        assert_eq!(
            btns.len(),
            5,
            "{car_key} must keep all 5 carousel_thumb parts"
        );
        for (idx, &btn) in btns.iter().enumerate() {
            assert!(
                scene.tree.eligibility(btn).is_painted(),
                "{car_key} thumb {} must remain visible and painted",
                idx + 1
            );
            assert_eq!(
                scene.tree.semantic_node(btn).unwrap().label.as_deref(),
                Some(format!("Page {}", idx + 1).as_str())
            );
        }
        let b5 = scene.tree.visual_bounds(btns[4]).unwrap();
        scene.click_point([b5.x + b5.width * 0.5, b5.y + b5.height * 0.5]);
        assert_eq!(
            scene.page(car_key),
            expected_last,
            "{car_key} clicking thumb 5 must navigate to last page {expected_last}"
        );
    }

    // P2-13: Verify compound_carousel story vertical viewport does NOT clip DemoCard at 1.0x, 2.0x text scale, or narrow width!
    for (label, viewport, font_scale) in [
        ("1x-desktop", [960.0, 760.0], 1.0),
        ("2x-text-scale", [960.0, 1200.0], 2.0),
        ("2x-narrow", [640.0, 1400.0], 2.0),
    ] {
        let env = SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0)
            .with_font_scale(font_scale);
        let story = Scene::from_story_env(env);
        // Find the vertical carousel ("Vertical release notes") and assert viewport height >= every slide's child card height.
        let mut found_vertical = false;
        for node in story.mount.live_nodes() {
            let Some(car_id) = story.base.control(node) else {
                continue;
            };
            if story.tree.state_attr(node, "data-orientation") != Some("vertical") {
                continue;
            }
            found_vertical = true;
            let state = story.base.state(car_id).unwrap();
            let vp_node = state
                .parts()
                .iter()
                .find(|p| p.owner().part().0 == "viewport")
                .unwrap()
                .node();
            let vp_h = story.tree.content_bounds(vp_node).unwrap().height;
            assert!(
                vp_h >= 160.0 * font_scale.max(1.0) * 0.9,
                "{label}: vertical viewport height {vp_h} did not scale cleanly with font_scale={font_scale}"
            );
            for slide in state
                .parts()
                .iter()
                .filter(|p| p.owner().part().0 == "slide")
            {
                for &child in story.tree.children(slide.node()) {
                    let card_h = story.tree.bounds(child).unwrap().height;
                    assert!(
                        card_h <= vp_h + 1.0,
                        "{label}: vertical DemoCard height {card_h} clipped by viewport height {vp_h}"
                    );
                }
            }
        }
        assert!(
            found_vertical,
            "{label}: missing vertical carousel in compound_carousel story"
        );
    }
}

#[test]
fn p2_1_and_p2_14_five_plus_carousels_and_story_zero_byte_steady_state_and_lease_lifecycle() {
    // 1. Real compound_carousel story (contains 5 track carousels!) allocates 0 B in steady state!
    let mut story = Scene::from_story_env(SurfaceEnvironment::new(
        ViewportMetrics::new([960.0, 760.0]),
        1.0,
        1.0,
    ));
    // Pause the looping showcase's autoplay so all 5 carousels are settled & idle.
    for node in story.mount.live_nodes().collect::<Vec<_>>() {
        if let Some(id) = story.base.control(node) {
            let _ = story
                .base
                .set_carousel_autoplay_paused(&mut story.tree, id, true);
        }
    }
    story.settle(240);
    story.base.sync_layout(&mut story.tree);
    story
        .base
        .flush(&mut story.tree, &mut story.store, &mut story.mount)
        .unwrap();
    let mut frame = story.frame;
    let story_allocs = allocation_counter::measure(|| {
        for _ in 0..32 {
            frame += 1;
            story.base.advance(
                &mut story.tree,
                &mut story.store,
                frame,
                Duration::from_millis(16),
            );
            story.base.sync_layout(&mut story.tree);
            story
                .base
                .flush(&mut story.tree, &mut story.store, &mut story.mount)
                .unwrap();
        }
    });
    assert_eq!(
        story_allocs.bytes_total, 0,
        "compound_carousel story (5 track carousels) allocated in steady state: {story_allocs:?}"
    );
    assert_eq!(story_allocs.count_total, 0);

    // 1b. Six active autoplay track carousels also allocate 0 B across sync_all_tracks + refresh_timers!
    let six_auto = r#"@fret(1)
export component Main() {
    col(w: 400px, h: 600px, gap: 4px) {
        for i in [1, 2, 3, 4, 5, 6] key i {
            carousel(w: 200px, h: 80px, loop: true, autoplay: 5000) {
                frame(w: 200px, h: 80px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
                    row(w: 200px, h: 80px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                        row(w: 200px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                        row(w: 200px, h: 80px) @wire(headless::Carousel::Slide) as part slide
                    }
                }
            }
        }
    }
}
"#;
    let mut six = Scene::new(six_auto);
    six.step_ms(0);
    six.base.sync_layout(&mut six.tree);
    six.base
        .flush(&mut six.tree, &mut six.store, &mut six.mount)
        .unwrap();
    let mut six_frame = six.frame;
    let six_allocs = allocation_counter::measure(|| {
        for _ in 0..16 {
            six_frame += 1;
            six.base.advance(
                &mut six.tree,
                &mut six.store,
                six_frame,
                Duration::from_millis(16),
            );
            six.base.sync_layout(&mut six.tree);
            six.base
                .flush(&mut six.tree, &mut six.store, &mut six.mount)
                .unwrap();
        }
    });
    assert_eq!(
        six_allocs.bytes_total, 0,
        "6 autoplay track carousels allocated in steady state: {six_allocs:?}"
    );
    assert_eq!(six_allocs.count_total, 0);

    // 2. Vertical looping track with peeking slides: PROVE both track AND boundary leases are acquired
    // BEFORE asserting release on reload to discrete, orientation switch, and detach!
    let looping_vertical = r#"@fret(1)
export component Main() {
    carousel &car(key: "car", w: 200px, h: 240px, orientation: .vertical, loop: true, snap_align: .center) {
        frame(key: "vp", w: 200px, h: 200px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            col(key: "track", w: 200px, h: 200px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(key: "s1", w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(key: "s2", w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(key: "s3", w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(key: "s4", w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
        button(key: "next", w: 24px, h: 24px) @wire(headless::Carousel::Next) as part next
    }
}
"#;
    let mut scene = Scene::new(looping_vertical);
    // Page 1 centered at [50, 150] (track=+50); s4 [300, 400] shifts -400 to [-50, 50]!
    assert!(
        scene
            .tree
            .motion_sample_leased(scene.node("track"), MotionProperty::TranslateY),
        "must acquire vertical track lease BEFORE testing release"
    );
    assert!(
        scene
            .tree
            .motion_sample_leased(scene.node("s4"), MotionProperty::TranslateY),
        "must acquire vertical boundary loop lease on s4 BEFORE testing release"
    );
    assert!((scene.translate_y("track") - 50.0).abs() < 0.5);
    assert!((scene.translate_y("s4") - -400.0).abs() < 0.5);

    // Reload to discrete (remove carousel_track) -> BOTH track and boundary leases released!
    let discrete = r#"@fret(1)
export component Main() {
    carousel &car(key: "car", w: 200px, h: 240px, orientation: .vertical, loop: true) {
        col(key: "vp", w: 200px, h: 200px) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "s1", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            row(key: "s2", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            row(key: "s3", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
            row(key: "s4", w: 200px, h: 100px) @wire(headless::Carousel::Slide) as part slide
        }
    }
}
"#;
    let old_s4 = scene.node("s4");
    scene
        .base
        .reload(
            &mut scene.tree,
            &mut scene.store,
            &mut scene.mount,
            parse_blueprint(discrete).unwrap(),
        )
        .unwrap();
    scene.layout();
    assert!(
        !scene
            .tree
            .motion_sample_leased(old_s4, MotionProperty::TranslateY),
        "boundary loop lease must be released on reload to discrete"
    );

    // Re-mount looping vertical and test detach releases both track & boundary leases!
    let mut detach_scene = Scene::new(looping_vertical);
    let track_node = detach_scene.node("track");
    let s4_node = detach_scene.node("s4");
    assert!(
        detach_scene
            .tree
            .motion_sample_leased(track_node, MotionProperty::TranslateY)
    );
    assert!(
        detach_scene
            .tree
            .motion_sample_leased(s4_node, MotionProperty::TranslateY)
    );
    detach_scene.base.unmount(
        &mut detach_scene.tree,
        &mut detach_scene.store,
        &mut detach_scene.mount,
    );
    assert!(
        !detach_scene
            .tree
            .motion_sample_leased(track_node, MotionProperty::TranslateY),
        "detach must release track lease"
    );
    assert!(
        !detach_scene
            .tree
            .motion_sample_leased(s4_node, MotionProperty::TranslateY),
        "detach must release boundary loop lease"
    );
    let _ = CONTROL_TAGS;
}

#[test]
fn carousel_status_announcements_honor_manual_auto_hidden_and_empty_status() {
    let source = r#"@fret(1)
extern status_visible: Bool = "status_visible"
extern status_text: String = "status_text"
export component Main() {
    state page: Int = 1
    carousel(key: "car", w: 200px, h: 140px, page <=> page, autoplay: 1000, focus_mode: .all) {
        frame(key: "vp", w: 200px, h: 100px, overflow: .clip) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "track", w: 200px, h: 100px) @wire(headless::Carousel::CarouselTrack) as part carousel_track {
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
                row(w: 200px, h: 100px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            }
        }
        row(key: "status_wrap", visible: status_visible) {
            text(status_text, key: "status") @wire(headless::Carousel::Status) as part status
        }
        button(key: "next_btn", w: 32px, h: 32px) @wire(headless::Carousel::Next) as part next
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let status_visible = store.path("status_visible");
    let status_text = store.path("status_text");
    let _ = store.set(status_visible, UiValue::Bool(true));
    let _ = store.set(status_text, UiValue::Str("1 / 3".into()));
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    base.sync_layout(&mut tree);
    let mut announcements = tree.subscribe_a11y_announcements(mount.root());
    let _ = announcements.pull(&tree);

    let find = |tree: &UiTree, store: &DataStore, mount: &MountedBundle, key: &str| {
        mount
            .live_nodes()
            .find(|&n| crate::fixture::matches_key(tree, store, mount, n, key))
            .unwrap()
    };

    // 1. Autoplay tick stays silent (no tree.announce).
    let mut now = 0u64;
    let mut frame = 0u64;
    let tick = |base: &mut BaseRuntime,
                tree: &mut UiTree,
                store: &mut DataStore,
                mount: &mut MountedBundle,
                now: &mut u64,
                frame: &mut u64,
                ms: u64| {
        *frame += 1;
        *now += ms * 1_000_000;
        base.advance_with_timer_clock(
            tree,
            store,
            FrameClockSample {
                frame_epoch: *frame,
                monotonic_ns: *now,
                dt_seconds: (ms as f32) / 1000.0,
            },
        );
        base.flush(tree, store, mount).unwrap();
    };
    tick(
        &mut base, &mut tree, &mut store, &mut mount, &mut now, &mut frame, 1050,
    );
    assert!(
        announcements.pull(&tree).is_empty(),
        "autoplay step must remain silent"
    );

    // 2. Manual step with visible non-empty status relies on live status region (no duplicate announce).
    let next_btn = find(&tree, &store, &mount, "next_btn");
    assert!(tree.set_focus_in(mount.root(), next_btn));
    base.dispatch(
        &mut tree,
        &mut store,
        mount.root(),
        crate::common::key_down(KeyCode::Enter),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert!(
        announcements.pull(&tree).is_empty(),
        "manual step with visible live CarouselStatus must not double-announce"
    );

    // 3. Hiding CarouselStatus ancestor (`visible: false`) falls back to tree.announce on manual step!
    let _ = store.set(status_visible, UiValue::Bool(false));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let car = find(&tree, &store, &mount, "car");
    assert!(tree.set_focus_in(mount.root(), car));
    base.dispatch(
        &mut tree,
        &mut store,
        mount.root(),
        crate::common::key_down(KeyCode::Arrow(fret_core::NavDirection::Left)),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let hidden_msgs = announcements.pull(&tree);
    assert!(
        hidden_msgs
            .iter()
            .any(|m| m.text.contains("Page ") && m.text.contains(" of 3")),
        "hidden CarouselStatus must fall back to tree.announce, got {hidden_msgs:?}"
    );

    // 4. Visible but empty CarouselStatus text also falls back to tree.announce!
    let _ = store.set(status_visible, UiValue::Bool(true));
    let _ = store.set(status_text, UiValue::Str("".into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    base.dispatch(
        &mut tree,
        &mut store,
        mount.root(),
        crate::common::key_down(KeyCode::Arrow(fret_core::NavDirection::Right)),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let empty_msgs = announcements.pull(&tree);
    assert!(
        empty_msgs
            .iter()
            .any(|m| m.text.contains("Page ") && m.text.contains(" of 3")),
        "empty CarouselStatus must fall back to tree.announce, got {empty_msgs:?}"
    );
}
