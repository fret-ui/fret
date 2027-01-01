use super::*;

const SPLIT: &str = r#"
@fret(1)
export component Orrery() {
    row &case(key: "case", w: 320px, h: 110px) {
        split_pane &hinge(
            key: "hinge",
            default_value: 0.5,
            reset_ratio: 0.6,
            min_first: 90,
            min_second: 60,
            max_second: 210,
            w: 310px,
            h: 90px,
        ) {
            row(key: "bay-west") @wire(headless::SplitPane::First) as export part first {
                row(key: "wheel-set", w: 70px, h: 22px)
            }
            row &spindle(key: "spindle", w: 10px, h: .fill, a11y_label: "Resize bays") @wire(headless::SplitPane::Handle) as export part handle
            row(key: "bay-east") @wire(headless::SplitPane::Second) as export part second {
                row &drive(w: 36px, h: 16px)
            }
        }
    }
}
"#;

#[test]
fn split_pane_resizes_both_sides_and_publishes_the_constrained_range() {
    let mut ui = Surface::new(SPLIT, &[]);
    let divider = ui.node("spindle");
    let numeric = ui.tree.semantic_node(divider).unwrap();
    assert_eq!(numeric.role, SemanticsRole::Splitter);
    assert_eq!(numeric.orientation, Some(Orientation::Vertical));
    assert_eq!(numeric.controls, [ui.node("bay-west")]);
    let numeric = numeric.numeric.unwrap();
    near(numeric.min(), 0.3);
    near(numeric.max(), 0.8);
    near(
        f64::from(ui.tree.bounds(ui.node("bay-west")).unwrap().width),
        150.0,
    );
    let start = ui.center("spindle");
    let end = [start[0] + 120.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    assert!(ui.pointer(PointerButton::Primary, end, false));
    near(ui.state("hinge").accepted_value().as_f64().unwrap(), 0.8);
    ui.layout();
    near(
        f64::from(ui.tree.bounds(ui.node("bay-west")).unwrap().width),
        240.0,
    );
    near(
        f64::from(ui.tree.bounds(ui.node("bay-east")).unwrap().width),
        60.0,
    );
    assert!(ui.key(KeyCode::Home, Modifiers::default()));
    near(ui.state("hinge").accepted_value().as_f64().unwrap(), 0.3);
    assert!(ui.semantic("spindle", SemanticsActions::SET_VALUE, Some(0.65)));
    near(ui.state("hinge").accepted_value().as_f64().unwrap(), 0.65);
    ui.layout();
    let center = ui.center("spindle");
    assert!(ui.pointer(PointerButton::Primary, center, true));
    assert!(ui.pointer(PointerButton::Primary, center, false));
    near(ui.state("hinge").accepted_value().as_f64().unwrap(), 0.65);
    assert!(ui.pointer(PointerButton::Primary, center, true));
    let _ = ui.pointer(PointerButton::Primary, center, false);
    near(ui.state("hinge").accepted_value().as_f64().unwrap(), 0.6);
}

#[test]
fn split_pane_scales_infeasible_minima_to_the_space_after_the_handle_and_gaps() {
    let source = SPLIT
        .replace("min_first: 90", "min_first: 240")
        .replace("min_second: 60", "min_second: 160")
        .replace("max_second: 210", "max_second: 210, gap: 10px");
    let mut ui = Surface::new(&source, &[]);
    ui.layout();
    let split = ui.tree.bounds(ui.node("hinge")).unwrap();
    let first = ui.tree.bounds(ui.node("bay-west")).unwrap();
    let handle = ui.tree.bounds(ui.node("spindle")).unwrap();
    let second = ui.tree.bounds(ui.node("bay-east")).unwrap();
    near(f64::from(first.width), 168.0);
    near(f64::from(second.width), 112.0);
    near(f64::from(handle.x - (first.x + first.width)), 10.0);
    near(f64::from(second.x - (handle.x + handle.width)), 10.0);
    near(
        f64::from(second.x + second.width),
        f64::from(split.x + split.width),
    );
    let numeric = ui
        .tree
        .semantic_node(ui.node("spindle"))
        .unwrap()
        .numeric
        .unwrap();
    near(numeric.min(), 0.6);
    assert_eq!(numeric.min(), numeric.max());
}

#[test]
fn split_pane_layout_settles_after_resizing_and_restores_the_uncontrolled_axis() {
    let source = r#"@fret(1)
extern readonly vertical: Bool
export component Orrery() wraps headless::SplitPane {
    col(orientation: vertical ? .vertical : .horizontal, w: 100vw, h: 100vh,
        default_value: 0.25, min_first: 40, min_second: 50) {
        row(key: "first", w: 25px, h: 30px) @wire(headless::SplitPane::First) as part first
        row(w: 10px, h: 10px) @wire(headless::SplitPane::Handle) as part handle
        row(key: "second", w: 55px, h: 60px) @wire(headless::SplitPane::Second) as part second
    }
}
"#;
    let mut store = DataStore::new();
    let vertical = store.path("vertical");
    assert!(store.set(vertical, false.into()));
    let (mut base, mut tree, mut store, mut mount) = crate::common::mount(source, "Orrery", store);
    let root = mount.root();
    let first = tree.find_by_key(root, "first").unwrap();
    let second = tree.find_by_key(root, "second").unwrap();
    let viewport = ViewportMetrics::new([330.0, 240.0]);
    let settle = |base: &mut BaseRuntime, tree: &mut UiTree, viewport| {
        for _ in 0..2 {
            tree.layout(LayoutPass::new(viewport));
            base.sync_layout(tree);
        }
        assert!(!tree.needs_layout(&LayoutPass::new(viewport)));
    };

    settle(&mut base, &mut tree, viewport);
    near(f64::from(tree.bounds(first).unwrap().width), 80.0);
    near(f64::from(tree.bounds(second).unwrap().width), 240.0);

    let narrow = ViewportMetrics::new([150.0, 240.0]);
    settle(&mut base, &mut tree, narrow);
    near(f64::from(tree.bounds(first).unwrap().width), 40.0);
    near(f64::from(tree.bounds(second).unwrap().width), 100.0);

    assert!(store.set(vertical, true.into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    settle(&mut base, &mut tree, viewport);
    near(f64::from(tree.bounds(first).unwrap().width), 25.0);
    near(f64::from(tree.bounds(second).unwrap().width), 55.0);
    near(f64::from(tree.bounds(first).unwrap().height), 57.5);

    for _ in 0..3 {
        tree.clear_dirty();
        base.flush(&mut tree, &mut store, &mut mount).unwrap();
        assert!(
            !tree.needs_layout(&LayoutPass::new(viewport)),
            "idle publication dirtied {:?}",
            tree.dirty_nodes()
        );
        base.sync_layout(&mut tree);
        assert!(
            !tree.needs_layout(&LayoutPass::new(viewport)),
            "idle controller layout feedback dirtied {:?}",
            tree.dirty_nodes()
        );
    }
}

#[test]
fn split_pane_on_flow_never_wraps_panes() {
    let source = r#"@fret(1)
extern readonly vertical: Bool
export component FlowSplit() wraps headless::SplitPane {
    flow &split(
        w: 100vw,
        h: 100vh,
        dir: vertical ? .col : .row,
        wrap: false,
        orientation: vertical ? .vertical : .horizontal,
        default_value: 0.4,
        min_first: 40,
        min_second: 50,
    ) {
        col(key: "first", w: 1fr, h: 1fr, overflow: .clip) @wire(headless::SplitPane::First) as part first {}
        frame(key: "handle", w: vertical ? 1fr : 10px, h: vertical ? 10px : 1fr) @wire(headless::SplitPane::Handle) as part handle {}
        col(key: "second", w: 1fr, h: 1fr, overflow: .clip) @wire(headless::SplitPane::Second) as part second {}
    }
}
"#;
    let mut store = DataStore::new();
    let vertical = store.path("vertical");
    assert!(store.set(vertical, false.into()));
    let (mut base, mut tree, mut store, mut mount) =
        crate::common::mount(source, "FlowSplit", store);
    let root = mount.root();
    let first = tree.find_by_key(root, "first").unwrap();
    let handle = tree.find_by_key(root, "handle").unwrap();
    let second = tree.find_by_key(root, "second").unwrap();
    let viewport = ViewportMetrics::new([310.0, 240.0]);
    for _ in 0..2 {
        tree.layout(LayoutPass::new(viewport));
        base.sync_layout(&mut tree);
    }
    let b1 = tree.bounds(first).unwrap();
    let bh = tree.bounds(handle).unwrap();
    let b2 = tree.bounds(second).unwrap();
    near(f64::from(b1.y), 0.0);
    near(f64::from(b2.y), 0.0);
    near(f64::from(b1.height), 240.0);
    near(f64::from(bh.height), 240.0);
    near(f64::from(b2.height), 240.0);
    near(f64::from(b1.width), 120.0);
    near(f64::from(bh.width), 10.0);
    near(f64::from(b2.width), 180.0);
    assert!(b1.x < bh.x && bh.x < b2.x);

    assert!(store.set(vertical, true.into()));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    for _ in 0..2 {
        tree.layout(LayoutPass::new(viewport));
        base.sync_layout(&mut tree);
    }
    let b1 = tree.bounds(first).unwrap();
    let bh = tree.bounds(handle).unwrap();
    let b2 = tree.bounds(second).unwrap();
    near(f64::from(b1.width), 310.0);
    near(f64::from(bh.width), 310.0);
    near(f64::from(b2.width), 310.0);
    near(f64::from(b1.height), 92.0);
    near(f64::from(bh.height), 10.0);
    near(f64::from(b2.height), 138.0);
    assert!(b1.y < bh.y && bh.y < b2.y);
}

#[test]
fn split_pane_handle_publishes_the_physical_resize_cursor() {
    for (source, cursor) in [
        (SPLIT.to_owned(), CursorIcon::EwResize),
        (
            SPLIT
                .replace("min_first: 90", "min_first: 20")
                .replace("min_second: 60", "min_second: 20")
                .replace(
                    "reset_ratio: 0.6",
                    "reset_ratio: 0.6, orientation: .vertical",
                )
                .replace("w: 10px, h: .fill", "w: .fill, h: 10px"),
            CursorIcon::NsResize,
        ),
    ] {
        let mut ui = Surface::new(&source, &[]);
        ui.motion([0.0, 0.0], ui.center("spindle"));
        assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), cursor);
    }
}

#[test]
fn split_pane_collapse_when_empty_is_a_typed_opt_in() {
    let source = r#"@fret(1)
extern readonly collapse_empty: Bool
extern readonly details_open: Bool
export component Orrery() wraps headless::SplitPane {
    row(key: "split", w: 310px, h: 90px, gap: 5px,
        default_value: 0.4, collapse_when_empty: collapse_empty) {
        row(key: "first") @wire(headless::SplitPane::First) as part first
        frame(key: "handle", w: 10px, h: 1fr) @wire(headless::SplitPane::Handle) as part handle
        row(key: "collapse-when-empty") @wire(headless::SplitPane::Second) as part second {
            if details_open { frame(w: 20px, h: 20px) }
        }
    }
}
"#;
    let mut ui = Surface::tagged(
        source,
        &[
            ("collapse_empty", false.into()),
            ("details_open", false.into()),
        ],
    );
    let first = ui.node("first");
    let handle = ui.node("handle");
    let second = ui.node("collapse-when-empty");
    let occupant = ui.tree.occupant_id(second);
    let width = |ui: &Surface| f64::from(ui.tree.bounds(first).unwrap().width);
    near(width(&ui), 116.0);
    assert!(ui.tree.is_available(handle));

    ui.update("collapse_empty", true);
    near(width(&ui), 310.0);
    assert!(!ui.tree.is_available(second));
    assert!(!ui.tree.is_available(handle));
    assert_eq!(ui.state("split").accepted_value(), &0.4.into());

    ui.update("details_open", true);
    near(width(&ui), 116.0);
    assert!(ui.tree.is_available(handle));
    assert_eq!(ui.tree.occupant_id(second), occupant);

    ui.update("details_open", false);
    near(width(&ui), 310.0);
    assert!(!ui.tree.is_available(handle));
    ui.update("collapse_empty", false);
    near(width(&ui), 116.0);
    assert!(ui.tree.is_available(handle));
}

const PIXEL_RAIL: &str = r#"@fret(1)
extern expanded_width: Number
extern readonly collapsed: Bool
export component Orrery() wraps headless::SplitPane {
    row(key: "split", w: 320px, h: 90px, gap: 6px, value_unit: .pixels,
        value <=> expanded_width, min_first: collapsed ? 48 : 90,
        max_first: collapsed ? 48 : 180, min_second: 100, reset_size: 120, step: 8) {
        col(key: "navigation", w: 1fr, h: 1fr) @wire(headless::SplitPane::First) as part first
        frame(key: "handle", w: 10px, h: 1fr,
            display: collapsed ? .none : .auto) @wire(headless::SplitPane::Handle) as part handle
        col(key: "content", w: 1fr, h: 1fr) @wire(headless::SplitPane::Second) as part second
    }
}
"#;

#[test]
fn split_pane_pixel_rail_fills_remaining_width_and_preserves_host_value() {
    let mut ui = Surface::tagged(
        PIXEL_RAIL,
        &[
            ("expanded_width", 150.0.into()),
            ("collapsed", false.into()),
        ],
    );
    let navigation = ui.node("navigation");
    let content = ui.node("content");
    let handle = ui.node("handle");
    let widths =
        |ui: &Surface| [navigation, content].map(|node| ui.tree.bounds(node).unwrap().width);
    assert_eq!(widths(&ui), [150.0, 148.0]);
    ui.focus("handle");
    assert!(ui.key(KeyCode::Arrow(NavDirection::Right), Modifiers::default()));
    let key = ui.state("split").edit_key().unwrap();
    assert_eq!(ui.state("split").draft_value(), Some(&158.0.into()));
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        key,
        WriteOutcome::Accepted {
            canonical: 158.0.into(),
            revision: 7,
        }
    ));
    ui.update("expanded_width", 158.0);

    ui.update("collapsed", true);
    assert_eq!(widths(&ui), [48.0, 266.0]);
    assert!(!ui.tree.is_available(handle));
    assert_eq!(ui.state("split").accepted_value(), &158.0.into());
    assert!(ui.actions().iter().all(|action| !matches!(action,
        UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(value), .. }
            if value == &UiValue::F64(48.0)
    )));

    ui.update("collapsed", false);
    assert_eq!(widths(&ui), [158.0, 140.0]);
    let center = ui.center("handle");
    for _ in 0..2 {
        let _ = ui.pointer(PointerButton::Primary, center, true);
        let _ = ui.pointer(PointerButton::Primary, center, false);
    }
    assert_eq!(ui.state("split").draft_value(), Some(&120.0.into()));
}

#[test]
fn split_reveal_preserves_natural_size_and_velocity_even_at_the_expanded_minimum() {
    let source = PIXEL_RAIL.replace("step: 8", "step: 8, reveal_duration: 180ms");
    let mut ui = Surface::tagged(
        &source,
        &[("expanded_width", 90.0.into()), ("collapsed", false.into())],
    );
    let nav = ui.node("navigation");
    let content = ui.node("content");
    let width = |ui: &Surface| ui.tree.local_bounds(nav).unwrap().width;
    let advance = |ui: &mut Surface, frame, ms| {
        ui.runtime.advance(
            &mut ui.tree,
            &mut ui.store,
            frame,
            Duration::from_millis(ms),
        );
        ui.layout();
        width(ui)
    };
    ui.update("collapsed", true);
    assert_eq!(width(&ui), 90.0);
    let first = advance(&mut ui, 1, 16);
    assert!(first > 48.0 && first < 90.0);
    let previous = advance(&mut ui, 2, 47);
    let middle = advance(&mut ui, 3, 1);
    assert_eq!(ui.tree.reveal_natural_extent(nav, 0), Some(90.0));
    assert!((ui.tree.bounds(content).unwrap().x - middle - 6.0).abs() < 0.01);
    ui.update("collapsed", false);
    assert!((width(&ui) - middle).abs() < 0.01);
    let next = advance(&mut ui, 4, 1);
    assert!(next < middle && ((next - middle) - (middle - previous)).abs() < 0.025);
    for frame in 5..15 {
        ui.update("collapsed", frame % 2 == 1);
        assert!((48.0..=90.0).contains(&advance(&mut ui, frame, 8)));
        assert_eq!(ui.tree.reveal_natural_extent(nav, 0), Some(90.0));
    }
    assert_eq!(advance(&mut ui, 15, 1000), 90.0);
    assert_eq!(ui.tree.reveal_natural_extent(nav, 0), None);
    ui.update("collapsed", true);
    ui.tree.set_reduced_motion(true);
    assert_eq!(advance(&mut ui, 16, 0), 48.0);
    assert_eq!(ui.state("split").accepted_value(), &90.0.into());
}

const RESIZABLE: &str = r#"@fret(1)
struct Panel { id: String; min_size: Number; max_size: Number?; default_size: Number; collapsible: Bool }
struct PanelSize { id: String; size: Number }
extern readonly specs: List<Panel>
extern sizes: List<PanelSize>
export component Orrery() wraps headless::ResizablePanelGroup {
    flow &group(key: "group", w: 310px, h: 310px, orientation: .horizontal,
        wrap: false, step: 10, panels: specs, value <=> sizes) {
        for panel, index in specs key panel.id {
            if index > 0 {
                frame(item_key: panel.id, key: f"divider-{panel.id}",
                    w: 5px, h: 1fr, a11y_label: panel.id) @wire(headless::ResizablePanelGroup::Handle) as part handle
            }
            col(item_key: panel.id, key: panel.id, w: 1fr, h: 1fr) @wire(headless::ResizablePanelGroup::Panel) as part panel
        }
    }
}
"#;

fn resizable_specs(ids: [&str; 3]) -> UiValue {
    UiValue::List(
        ids.into_iter()
            .map(|id| {
                let (minimum, maximum, collapse) = match id {
                    "left" => (40.0, 130.0, false),
                    "middle" => (60.0, 210.0, true),
                    _ => (50.0, 200.0, false),
                };
                UiValue::Object(Arc::new(
                    [
                        ("id".into(), UiValue::from(id)),
                        ("min_size".into(), UiValue::F64(minimum)),
                        ("max_size".into(), UiValue::F64(maximum)),
                        ("default_size".into(), UiValue::F64(100.0)),
                        ("collapsible".into(), UiValue::Bool(collapse)),
                    ]
                    .into_iter()
                    .collect(),
                ))
            })
            .collect(),
    )
}

fn resizable_sizes(sizes: [(&str, f64); 3]) -> UiValue {
    UiValue::List(
        sizes
            .into_iter()
            .map(|(id, size)| {
                UiValue::Object(Arc::new(
                    [
                        ("id".into(), UiValue::from(id)),
                        ("size".into(), UiValue::F64(size)),
                    ]
                    .into_iter()
                    .collect(),
                ))
            })
            .collect(),
    )
}

#[test]
fn resizable_panel_group_commits_one_keyed_layout_per_pointer_gesture() {
    let initial = resizable_sizes([("right", 100.0), ("left", 80.0), ("middle", 120.0)]);
    let mut ui = Surface::tagged(
        RESIZABLE,
        &[
            ("specs", resizable_specs(["left", "middle", "right"])),
            ("sizes", initial.clone()),
        ],
    );
    let handle = ui.node("divider-middle");
    let semantic = ui.tree.semantic_node(handle).unwrap();
    assert_eq!(semantic.role, SemanticsRole::Splitter);
    assert_eq!(semantic.controls, [ui.node("left")]);
    assert_eq!(semantic.numeric.unwrap().value(), 80.0);

    let start = ui.center("divider-middle");
    let end = [start[0] + 60.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    let next = resizable_sizes([("left", 130.0), ("middle", 70.0), ("right", 100.0)]);
    assert_eq!(ui.state("group").draft_value(), Some(&next));
    assert_eq!(ui.state("group").accepted_value(), &initial);
    assert!(ui.pointer(PointerButton::Primary, end, false));
    let edit = ui.state("group").edit_key().unwrap();
    let actions = ui.actions();
    assert!(
        matches!(actions.as_slice(), [
        UiAction::SetPath { phase: EditPhase::Begin, tx: begin, .. },
        UiAction::SetPath { phase: EditPhase::Live, tx: live, mode: EditMode::Absolute(preview), .. },
        UiAction::SetPath { phase: EditPhase::Commit, tx: commit, mode: EditMode::Absolute(value), .. },
    ] if begin.0 == edit.tx() && live == begin && commit == begin && preview == &next && value == &next),
        "{actions:?}"
    );
    let canonical = resizable_sizes([("right", 100.0), ("left", 125.0), ("middle", 75.0)]);
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        edit,
        WriteOutcome::Accepted {
            canonical: canonical.clone(),
            revision: 7,
        }
    ));
    ui.layout();
    assert_eq!(ui.state("group").accepted_value(), &canonical);
    assert_eq!(ui.tree.bounds(ui.node("left")).unwrap().width, 125.0);
    assert_eq!(ui.tree.bounds(ui.node("right")).unwrap().width, 100.0);
}

#[test]
fn resizable_panel_group_reorder_preserves_keys_and_cancels_stale_drag() {
    let initial = resizable_sizes([("right", 100.0), ("left", 80.0), ("middle", 120.0)]);
    let mut ui = Surface::tagged(
        RESIZABLE,
        &[
            ("specs", resizable_specs(["left", "middle", "right"])),
            ("sizes", initial.clone()),
        ],
    );
    let keys = ["left", "middle", "right", "divider-middle"];
    let occupants = keys.map(|key| ui.tree.occupant_id(ui.node(key)));
    let start = ui.center("divider-middle");
    let end = [start[0] + 25.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    ui.update("specs", resizable_specs(["left", "right", "middle"]));

    assert_eq!(keys.map(|key| ui.tree.occupant_id(ui.node(key))), occupants);
    assert_eq!(ui.state("group").accepted_value(), &initial);
    assert!(ui.state("group").draft_value().is_none());
    let handle = ui.node("divider-middle");
    let right = ui.node("right");
    assert_eq!(ui.tree.bounds(right).unwrap().width, 100.0);
    assert_eq!(ui.tree.bounds(ui.node("middle")).unwrap().width, 120.0);
    assert_eq!(ui.tree.semantic_node(handle).unwrap().controls, [right]);
    let _ = ui.pointer(PointerButton::Primary, end, false);
    assert!(ui.actions().iter().all(|action| !matches!(
        action,
        UiAction::SetPath {
            phase: EditPhase::Commit,
            ..
        }
    )));
    ui.focus("divider-middle");
    assert!(ui.key(KeyCode::Arrow(NavDirection::Right), Modifiers::default()));
    assert_eq!(
        ui.state("group").draft_value(),
        Some(&resizable_sizes([
            ("left", 80.0),
            ("right", 110.0),
            ("middle", 110.0),
        ]))
    );
}

#[test]
fn resizable_panel_group_restores_surviving_sizes_when_panels_change() {
    let initial = resizable_sizes([("left", 80.0), ("middle", 100.0), ("right", 120.0)]);
    let mut ui = Surface::tagged(
        RESIZABLE,
        &[
            ("specs", resizable_specs(["left", "middle", "right"])),
            ("sizes", initial.clone()),
        ],
    );
    let survivors = ["left", "right"].map(|id| ui.tree.occupant_id(ui.node(id)));

    ui.update("specs", resizable_specs(["left", "new", "right"]));
    assert_eq!(
        ["left", "right"].map(|id| ui.tree.occupant_id(ui.node(id))),
        survivors
    );
    assert_eq!(ui.state("group").accepted_value(), &initial);
    let widths = ["left", "new", "right"].map(|id| ui.tree.bounds(ui.node(id)).unwrap().width);
    assert_eq!(widths, [80.0, 100.0, 120.0]);
    assert!(ui.actions().is_empty());
}

#[test]
fn resizable_panel_semantic_steps_cross_the_collapse_gap_in_both_directions() {
    let source = RESIZABLE.replace(
        "extern sizes: List<PanelSize>",
        "state sizes: List<PanelSize> = []",
    );
    let mut ui = Surface::tagged(
        &source,
        &[("specs", resizable_specs(["left", "middle", "right"]))],
    );
    for (action, hint, middle) in [
        (SemanticsActions::SET_VALUE, Some(10.0), 0.0),
        (SemanticsActions::INCREMENT, None, 60.0),
        (SemanticsActions::DECREMENT, Some(50.0), 0.0),
    ] {
        assert!(ui.semantic("divider-right", action, hint));
        ui.runtime
            .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
            .unwrap();
        assert_eq!(
            ui.state("group").accepted_value(),
            &resizable_sizes([
                ("left", 100.0),
                ("middle", middle),
                ("right", 200.0 - middle),
            ])
        );
    }
}

#[test]
fn resizable_panel_group_collapses_and_resets_whole_vertical_layout() {
    let source = RESIZABLE
        .replace("orientation: .horizontal", "orientation: .vertical")
        .replace("w: 5px, h: 1fr", "w: 1fr, h: 5px")
        .replace(
            "extern sizes: List<PanelSize>",
            "state sizes: List<PanelSize> = []",
        );
    let mut ui = Surface::tagged(
        &source,
        &[("specs", resizable_specs(["left", "middle", "right"]))],
    );
    ui.focus("divider-right");
    assert!(ui.key(KeyCode::Enter, Modifiers::default()));
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    let middle = ui.node("middle");
    let occupant = ui.tree.occupant_id(middle);
    assert!(!ui.tree.is_available(middle));
    assert_eq!(
        ui.state("group").accepted_value(),
        &resizable_sizes([("left", 100.0), ("middle", 0.0), ("right", 200.0),])
    );
    assert!(ui.key(KeyCode::Arrow(NavDirection::Down), Modifiers::default()));
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert!(ui.tree.is_available(middle));
    assert_eq!(
        ui.state("group").accepted_value(),
        &resizable_sizes([("left", 100.0), ("middle", 60.0), ("right", 140.0),])
    );
    ui.layout();
    assert_eq!(ui.tree.bounds(middle).unwrap().height, 60.0);
    assert_eq!(ui.tree.occupant_id(middle), occupant);
    let center = ui.center("divider-right");
    for _ in 0..2 {
        let _ = ui.pointer(PointerButton::Primary, center, true);
        let _ = ui.pointer(PointerButton::Primary, center, false);
    }
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert_eq!(
        ui.state("group").accepted_value(),
        &resizable_sizes([("left", 100.0), ("middle", 100.0), ("right", 100.0),])
    );
}

#[test]
fn continuous_split_drag_updates_the_controlled_pane_without_allocations() {
    assert_active_drag(SPLIT, "spindle", "hinge", [3., 0.], Some("bay-west"));
}

fn advance_reveal(ui: &mut Surface, frame: u64, millis: u64) {
    ui.runtime.advance(
        &mut ui.tree,
        &mut ui.store,
        frame,
        Duration::from_millis(millis),
    );
    ui.layout();
}

#[test]
fn split_drag_claims_the_live_extent_only_after_slop() {
    let source = PIXEL_RAIL.replace("step: 8", "step: 8, reveal_duration: 180ms");
    let mut ui = Surface::tagged(
        &source,
        &[("expanded_width", 170.0.into()), ("collapsed", true.into())],
    );
    let first = ui.node("navigation");
    let width = |ui: &Surface| ui.tree.bounds(first).unwrap().width;
    ui.update("collapsed", false);
    advance_reveal(&mut ui, 1, 64);
    let start = ui.center("handle");
    let down = width(&ui);
    assert!((90.0..160.0).contains(&down), "{down}");
    assert!(ui.pointer(PointerButton::Primary, start, true));
    ui.layout();
    assert_eq!(width(&ui), down);
    advance_reveal(&mut ui, 2, 8);
    let live = width(&ui);
    assert!(live > down && live < 170.0);
    let point = [start[0] + 12.0, start[1]];
    assert!(ui.motion(start, point));
    ui.layout();
    assert!(
        (width(&ui) - live - 12.0).abs() < 0.01,
        "{live} -> {}",
        width(&ui)
    );
    let end = [point[0] - 4.0, point[1]];
    assert!(ui.motion(point, end));
    ui.layout();
    assert!((width(&ui) - live - 8.0).abs() < 0.01);
    assert!(ui.pointer(PointerButton::Primary, end, false));
}

#[test]
fn split_early_ratio_drag_tracks_the_clip_before_the_expanded_minimum() {
    let source = PIXEL_RAIL
        .replace("step: 8", "step: 0.05, reveal_duration: 180ms")
        .replace(".pixels", ".ratio")
        .replace("reset_size: 120", "reset_ratio: 0.5");
    let mut ui = Surface::tagged(
        &source,
        &[("expanded_width", 0.5.into()), ("collapsed", true.into())],
    );
    ui.update("collapsed", false);
    advance_reveal(&mut ui, 1, 16);
    let start = ui.center("handle");
    let first = ui.node("navigation");
    let live = ui.tree.bounds(first).unwrap().width;
    assert!((48.0..78.0).contains(&live));
    assert!(ui.pointer(PointerButton::Primary, start, true));
    let mut prev = start;
    for dx in [12., 20., 70.] {
        let point = [start[0] + dx, start[1]];
        assert!(ui.motion(prev, point));
        ui.layout();
        let width = ui.tree.bounds(first).unwrap().width;
        assert!((width - live - dx).abs() < 0.01, "{width} vs {live} + {dx}");
        prev = point;
    }
    assert!(ui.pointer(PointerButton::Primary, prev, false));
}

#[test]
fn split_arrow_and_host_resizes_to_minimum_are_immediate() {
    let source = PIXEL_RAIL.replace("step: 8", "step: 8, reveal_duration: 180ms");
    let mut ui = Surface::tagged(
        &source,
        &[
            ("expanded_width", 150.0.into()),
            ("collapsed", false.into()),
        ],
    );
    let first = ui.node("navigation");
    ui.update("expanded_width", 90.0);
    assert_eq!(ui.tree.bounds(first).unwrap().width, 90.0);
    ui.update("expanded_width", 98.0);
    assert_eq!(ui.tree.bounds(first).unwrap().width, 98.0);
    ui.focus("handle");
    assert!(ui.key(KeyCode::Arrow(NavDirection::Left), Modifiers::default()));
    ui.layout();
    assert_eq!(ui.tree.bounds(first).unwrap().width, 90.0);
    assert_eq!(ui.tree.reveal_natural_extent(first, 0), None);
}

#[test]
fn split_enter_reveals_but_arrow_steps_stay_immediate() {
    let source = SPLIT.replace(
        "default_value: 0.5",
        "default_value: 0.5, reveal_duration: 180ms",
    );
    let mut ui = Surface::new(&source, &[]);
    ui.focus("spindle");
    let first = ui.node("bay-west");
    let width = |ui: &Surface| ui.tree.bounds(first).unwrap().width;
    assert!(ui.key(KeyCode::Enter, Modifiers::default()));
    ui.layout();
    assert_eq!(width(&ui), 150.0);
    advance_reveal(&mut ui, 1, 48);
    assert!((90.01..149.99).contains(&width(&ui)));
    assert!(ui.tree.bounds(ui.node("bay-east")).unwrap().width <= 210.0);
    advance_reveal(&mut ui, 2, 1000);
    for (direction, expected) in [(NavDirection::Right, 105.), (NavDirection::Left, 90.)] {
        assert!(ui.key(KeyCode::Arrow(direction), Modifiers::default()));
        ui.layout();
        assert_eq!(width(&ui), expected);
        assert_eq!(ui.tree.reveal_natural_extent(first, 0), None);
    }
}

#[test]
fn horizontal_disclosure_interactive_rail_and_surface_contrast() {
    let source = r#"@fret(1)
extern readonly collapsed: Bool
export component Orrery() {
    row(w: 320px, h: 90px) {
        collapsible(display: .contents, orientation: .horizontal, open: !collapsed, collapsed_extent: 48dp, reveal_duration: 180ms) {
            frame(display: .none) @wire(headless::Collapsible::Trigger)
            col(key: "navigation", w: collapsed ? 48dp : 240dp, h: 90px) @wire(headless::Collapsible::Content) {
                row(key: "icon", w: 16dp, h: 16dp)
            }
        }
    }
}
"#;
    let mut ui = Surface::tagged(source, &[("collapsed", false.into())]);
    let first = ui.node("navigation");
    ui.update("collapsed", true);
    advance_reveal(&mut ui, 1, 64);
    assert_eq!(ui.tree.reveal_natural_extent(first, 0), Some(240.0));
    advance_reveal(&mut ui, 2, 1000);
    assert_eq!(ui.tree.bounds(first).unwrap().width, 48.0);
    assert!(ui.tree.is_available(ui.node("icon")));
    ui.update("collapsed", false);
    assert_eq!(ui.tree.bounds(first).unwrap().width, 48.0);
    advance_reveal(&mut ui, 3, 32);
    assert!((48.01..239.99).contains(&ui.tree.bounds(first).unwrap().width));
    let mut env =
        fret_data::SurfaceEnvironment::new(ViewportMetrics::new([320.0, 220.0]), 1.0, 1.0);
    env.high_contrast = true;
    ui.store
        .set_surface_environment(&ui.tree, ui.mount.root(), env);
    advance_reveal(&mut ui, 4, 0);
    assert_eq!(ui.tree.bounds(first).unwrap().width, 240.0);
    let source = PIXEL_RAIL.replace("step: 8", "step: 8, reveal_duration: 180ms");
    let mut ui = Surface::tagged(
        &source,
        &[
            ("expanded_width", 150.0.into()),
            ("collapsed", false.into()),
        ],
    );
    ui.store
        .set_surface_environment(&ui.tree, ui.mount.root(), env);
    ui.update("collapsed", true);
    assert_eq!(ui.tree.bounds(ui.node("navigation")).unwrap().width, 48.0);
}
