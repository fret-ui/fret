use std::{sync::Arc, time::Duration};

use fret_a11y::accesskit::{Action, Role, Toggled};
use fret_core::{
    EditMode, EditPhase, KeyCode, NavDirection, PointerId, PseudoState, SeatId, UiAction,
    input::CommandDescriptor,
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{SurfaceEnvironment, UiValue};
use fret_render::Color;
use fret_test::FretTester;

use super::{
    AccessFrame, center, click, down, labelled_role, mount, move_to, press, replace_text, tick, up,
};
use crate::{package_fixtures::part, paint_probe};

fn commit(ui: &mut FretTester, path: &str) -> UiAction {
    let path = ui.store.path(path);
    let actions = ui.take_output().actions;
    let mut commits = actions.iter().filter(|action| {
        matches!(
            action,
            UiAction::SetPath {
                phase: EditPhase::Commit,
                ..
            }
        )
    });
    let write = commits
        .next()
        .unwrap_or_else(|| panic!("missing commit: {actions:?}"));
    assert!(commits.next().is_none(), "duplicate commits: {actions:?}");
    assert!(
        matches!(write, UiAction::SetPath { path: target, seat: SeatId::PRIMARY, .. } if *target == path)
    );
    write.clone()
}

#[test]
fn split_panel_disabled_drag_and_double_click_reset_share_host_ratio() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern ratio: Number
extern disabled: Bool
"#,
        r#"
col(disabled: disabled) {
    SplitPanel(
        value <=> ratio,
        reset_ratio: 0.5,
        label: "Resize views",
        min_first: 60,
        min_second: 60,
        w: 400px,
        h: 100px,
    ) {
        fill first {
            text("Source")
        }
        fill second {
            text("Preview")
        }
    }
}
"#,
        &[("ratio", 0.25.into()), ("disabled", true.into())],
    );
    let divider = part(&ui, "handle");
    let first = part(&ui, "first");
    let point = center(&ui, divider);
    assert!(AccessFrame::read(&ui).node(divider).is_disabled());
    down(&mut ui, point);
    move_to(&mut ui, point, [point[0] + 80.0, point[1]]);
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    up(&mut ui, point);
    tick(&mut ui);
    assert!(ui.take_output().actions.is_empty());
    let disabled = ui.store.path("disabled");
    assert!(ui.store.set(disabled, false.into()));
    tick(&mut ui);
    assert!(!AccessFrame::read(&ui).node(divider).is_disabled());
    let before = ui.tree.visual_bounds(first).unwrap().width;
    let point = center(&ui, divider);
    let end = [point[0] + 100.0, point[1]];
    down(&mut ui, point);
    move_to(&mut ui, point, end);
    tick(&mut ui);
    assert_eq!(
        ui.tree.pointer_capture(PointerId::Mouse).unwrap().target,
        divider
    );
    assert!(ui.tree.visual_bounds(first).unwrap().width > before + 90.0);
    up(&mut ui, end);
    tick(&mut ui);
    let drag = commit(&mut ui, "ratio");
    let UiAction::SetPath {
        path,
        mode: EditMode::Absolute(value),
        ..
    } = &drag
    else {
        panic!("expected absolute divider ratio")
    };
    let ratio = value.as_f64().unwrap();
    assert!((0.49..0.52).contains(&ratio), "dragged ratio: {ratio}");
    assert!(ui.store.set(*path, 0.6.into()));
    assert!(super::accept(&mut ui, &drag, 0.6.into()));
    ui.pump(Duration::from_millis(600)).unwrap();
    assert_eq!(
        AccessFrame::read(&ui).node(divider).numeric_value(),
        Some(0.6)
    );
    click(&mut ui, divider);
    click(&mut ui, divider);
    let reset = commit(&mut ui, "ratio");
    assert!(matches!(
        reset,
        UiAction::SetPath {
            mode: EditMode::Absolute(UiValue::F64(0.5)),
            ..
        }
    ));
    assert!(ui.store.set(*path, 0.5.into()));
    assert!(super::accept(&mut ui, &reset, 0.5.into()));
    tick(&mut ui);
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(
        AccessFrame::read(&ui).node(divider).numeric_value(),
        Some(0.5)
    );
}

fn painted_text(ui: &FretTester, value: &str) -> Option<fret_core::NodeId> {
    ui.tree.node_ids().find(|&node| {
        ui.tree.is_painted(node)
            && ui
                .tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == value)
    })
}

#[test]
fn narrow_log_console_reflows_the_same_selectable_message_at_double_text_scale() {
    let mut ui = mount(
        r#"import "@fret_ui/studio""#,
        r#"
LogConsole(
    label: "Build log",
    count: "1 entry",
    view_height: 190px,
    filters: false,
    rows: [
    { id: 1u64, time: "12:34:56.789", level: .Success, message: "Mesh imported", repeats: 1234,
      detail: "Assets / Environment / Dock" },
],
    w: 320px,
)
"#,
        &[],
    );
    let message = part(&ui, "message");
    let time = part(&ui, "time");
    let repeat = part(&ui, "repeats");
    let severity = painted_text(&ui, "Success").unwrap();
    let panel = ui.tree.visual_bounds(part(&ui, "console")).unwrap();
    assert!((panel.width - 320.0).abs() <= 0.5);

    for scale in [1.0, 2.0] {
        apply_preferences(&mut ui, scale, false);
        let message_bounds = ui.tree.visual_bounds(message).unwrap();
        let time_bounds = ui.tree.visual_bounds(time).unwrap();
        assert!(message_bounds.width >= 64.0, "{message_bounds:?}");
        assert_eq!(message_bounds.y > time_bounds.y + 1.0, scale == 2.0);
        assert_eq!(part(&ui, "message"), message);
        paint_probe::assert_full_ink(
            &mut ui,
            &[
                (time, "12:34:56.789"),
                (severity, "Success"),
                (message, "Mesh imported"),
                (repeat, "×1234"),
            ],
            scale,
        );
    }
    #[cfg(feature = "cpu-golden")]
    paint_probe::capture(&mut ui, "log-console-320px-2x.png");
    let bounds = ui.tree.visual_bounds(message).unwrap();
    let start = [bounds.x + 1.0, bounds.y + bounds.height * 0.5];
    let end = [bounds.x + bounds.width - 1.0, start[1]];
    down(&mut ui, start);
    move_to(&mut ui, start, end);
    up(&mut ui, end);
    tick(&mut ui);
    assert_eq!(ui.tree.copy_selection(ui.root()), Some("Mesh imported"));
    assert!(ui.take_output().actions.is_empty());
}

fn apply_preferences(ui: &mut FretTester, scale: f32, high_contrast: bool) {
    let mut environment =
        SurfaceEnvironment::new(ViewportMetrics::new(super::SIZE.into()), 96.0, 1.0)
            .with_font_scale(scale);
    environment.high_contrast = high_contrast;
    ui.store
        .set_surface_environment(&ui.tree, ui.root(), environment);
    ui.set_viewport(environment.viewport);
    tick(ui);
}

#[test]
fn workbench_high_contrast_active_marker_does_not_replace_the_committed_selection() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
action edit_property(InspectorEditRequest)
"#,
        r#"
PropertyInspector(
    model: {
        document: 1u64,
        targets: [1u64],
        groups: [{ id: 1u64, label: "Display", fields: [{
            id: 2u64,
            label: "Quality",
            value: .Choice(1u64),
            choices: [
                { id: 1u64, label: "Simple" },
                { id: 2u64, label: "Detailed" },
            ],
        }] }],
    },
    w: 320px,
    h: 260px,
) {
    on edit(request: request) => emit edit_property(request)
}
"#,
        &[],
    );
    apply_preferences(&mut ui, 1.0, true);
    let trigger = labelled_role(&ui, "Quality", Some(SemanticsRole::ComboBox));
    assert!(ui.tree.set_focus_in(ui.root(), trigger));
    press(&mut ui, KeyCode::Enter);
    ui.pump_until_settled().unwrap();
    let [simple, detailed] =
        ["Simple", "Detailed"].map(|label| labelled_role(&ui, label, Some(SemanticsRole::Option)));
    press(&mut ui, KeyCode::Home);
    let both = ui.tree.style(simple).unwrap();
    let selection = both.decoration.unwrap();
    assert!(
        selection
            .shadows
            .iter()
            .any(|shadow| shadow.inset && shadow.spread > 0.0)
    );
    assert!(both.border_color.a > 0.0);
    press(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let access = AccessFrame::read(&ui);
    let owner = ui.tree.focused().unwrap();
    assert_eq!(
        access.node(owner).active_descendant(),
        Some(access.id(detailed))
    );
    assert_eq!(access.node(simple).is_selected(), Some(true));
    assert_eq!(access.node(detailed).is_selected(), Some(false));
    let selected = ui.tree.style(simple).unwrap();
    let active = ui.tree.style(detailed).unwrap();
    assert_eq!(selected.decoration.unwrap().shadows, selection.shadows);
    assert_eq!(selected.border_color.a, 0.0);
    assert!(
        active
            .decoration
            .is_none_or(|decoration| decoration.shadows.is_empty())
    );
    assert!(
        ui.tree
            .inspect_paint_border_widths(detailed)
            .unwrap()
            .0
            .iter()
            .any(|width| *width >= 4.0)
    );
    let panel = ui
        .tree
        .style(ui.tree.parent(detailed).unwrap())
        .unwrap()
        .background;
    let luminance = |color: Color| color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722;
    assert_eq!(active.border_color.a, 1.0);
    assert!((luminance(active.border_color) + 0.05) / (luminance(panel) + 0.05) >= 3.0);
    assert!(ui.take_output().actions.is_empty());
    #[cfg(feature = "cpu-golden")]
    paint_probe::capture(&mut ui, "workbench-inspector-hc-active-vs-selected.png");
    press(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert!(ui.take_output().actions.is_empty());
}

#[test]
fn log_console_query_to_zero_and_back_retires_the_empty_projection() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern readonly rows: List<LogEntry>
action search_logs(String) = "studio.search-logs"
"#,
        r#"
LogConsole(rows: rows, empty_label: "No matching log entries") {
    on search(query: query) => emit search_logs(query)
}
"#,
        &[("rows", log_rows(""))],
    );
    let search = labelled_role(&ui, "Search log messages", Some(SemanticsRole::TextInput));
    let query_logs = |ui: &mut FretTester, query| {
        replace_text(ui, search, query);
        let output = ui.take_output();
        assert!(
            matches!(
                output.actions.as_slice(),
                [UiAction::Trigger { action, payload: Some(payload), .. }]
                    if ui.store.action_interner().resolve(*action) == Some("studio.search-logs")
                        && payload.as_str() == Some(query)
            ),
            "{output:?}"
        );
        let rows = ui.store.path("rows");
        assert!(ui.store.set(rows, log_rows(query)));
        tick(ui);
    };
    assert!(painted_text(&ui, "Mesh imported").is_some());
    assert!(painted_text(&ui, "Font fallback").is_some());
    assert!(painted_text(&ui, "No matching log entries").is_none());
    click(&mut ui, search);
    query_logs(&mut ui, "shader");
    assert!(painted_text(&ui, "Mesh imported").is_none());
    assert!(painted_text(&ui, "Font fallback").is_none());
    let empty = painted_text(&ui, "No matching log entries").unwrap();
    let native = AccessFrame::read(&ui);
    assert_eq!(native.update.focus, native.id(search));
    assert_eq!(native.node(search).value(), Some("shader"));
    assert_eq!(native.node(empty).value(), Some("No matching log entries"));
    query_logs(&mut ui, "  FONT  ");
    assert!(painted_text(&ui, "Font fallback").is_some());
    assert!(painted_text(&ui, "Mesh imported").is_none());
    assert!(painted_text(&ui, "No matching log entries").is_none());
    assert!(AccessFrame::read(&ui).bridge.published_id(empty).is_none());
    assert!(ui.take_output().actions.is_empty());
}

fn log_rows(query: &str) -> UiValue {
    let query = query.trim().to_ascii_lowercase();
    UiValue::List(
        [
            (1_u64, "Mesh imported", 0_u64), // LogSeverity::Info
            (2_u64, "Font fallback", 1_u64), // LogSeverity::Warning
        ]
        .into_iter()
        .filter(|(_, message, _)| message.to_ascii_lowercase().contains(&query))
        .map(|(id, message, level)| {
            UiValue::Object(Arc::new(
                [
                    ("id".into(), id.into()),
                    ("time".into(), "".into()),
                    ("message".into(), message.into()),
                    ("level".into(), level.into()),
                    ("level_label".into(), UiValue::Null),
                    ("repeats".into(), 1_i64.into()),
                    ("detail".into(), "".into()),
                ]
                .into(),
            ))
        })
        .collect(),
    )
}

#[test]
fn command_palette_keeps_the_current_inset_during_press_and_executes_one_registered_command() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
state opened: Bool = false
state query: String = ""
"#,
        r#"CommandPalette(open <=> opened, query <=> query)"#,
        &[],
    );
    let action = ui
        .store
        .action_interner_mut()
        .intern("studio.align-selection");
    ui.tree
        .commands_mut()
        .register(CommandDescriptor::new(action, "Align selection"));
    let trigger = part(&ui, "trigger");
    click(&mut ui, trigger);
    ui.pump_until_settled().unwrap();
    let search = part(&ui, "input");
    assert_eq!(ui.tree.focused(), Some(search));
    let row = labelled_role(&ui, "Align selection", Some(SemanticsRole::Option));
    let native = AccessFrame::read(&ui);
    assert_eq!(
        native.node(search).active_descendant(),
        Some(native.id(row))
    );
    let inset = |ui: &FretTester| {
        ui.tree
            .style(row)
            .unwrap()
            .decoration
            .unwrap_or_else(|| {
                panic!(
                    "missing result decoration in {:?}",
                    ui.tree.pseudo_state(row)
                )
            })
            .shadows
            .into_iter()
            .find(|shadow| shadow.inset && shadow.spread == 2.0)
    };
    let resting = ui.tree.style(row).unwrap().background;
    let before = inset(&ui).expect("current result has a 2px inset");
    let point = center(&ui, row);
    down(&mut ui, point);
    tick(&mut ui);
    assert!(ui.tree.pseudo_state(row).contains(PseudoState::ACTIVE));
    assert_eq!(inset(&ui), Some(before));
    assert_ne!(ui.tree.style(row).unwrap().background, resting);
    assert!(ui.take_output().actions.is_empty());
    up(&mut ui, point);
    tick(&mut ui);
    let actions = ui.take_output().actions;
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { action: executed, seat: SeatId::PRIMARY, .. }] if *executed == action),
        "{actions:?}"
    );
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert!(ui.take_output().actions.is_empty());
}

#[test]
fn dock_tabs_keep_dirty_labels_and_selected_panel_during_an_rtl_veto() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern active: RowKey?
"#,
        r#"
DockTabBar(active <=> active, tabs: [
    { id: 1u64, label: "Mesh", dirty: true, closable: true },
    { id: 2u64, label: "Rig" },
])
"#,
        &[("active", 1_u64.into())],
    );
    let mesh = labelled_role(&ui, "Mesh, unsaved changes", Some(SemanticsRole::Tab));
    let rig = labelled_role(&ui, "Rig", Some(SemanticsRole::Tab));
    let native = AccessFrame::read(&ui);
    assert_eq!(native.node(mesh).is_selected(), Some(true));
    assert_eq!(native.node(rig).role(), Role::Tab);
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, mesh));
    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    tick(&mut ui);
    assert!(ui.tree.resolved_layout_direction(rig).is_rtl());
    press(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(ui.tree.focused(), Some(rig));
    let write = commit(&mut ui, "active");
    assert!(matches!(
        &write,
        UiAction::SetPath {
            mode: EditMode::Absolute(UiValue::U64(2)),
            ..
        }
    ));
    assert!(super::reject(&mut ui, &write));
    tick(&mut ui);
    let native = AccessFrame::read(&ui);
    assert_eq!(native.node(mesh).is_selected(), Some(true));
    assert_eq!(native.node(rig).is_selected(), Some(false));
    assert_eq!(native.update.focus, native.id(rig));
}

#[test]
fn tool_strip_toggle_and_radio_requests_follow_host_acceptance() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern enabled: Bool
extern active: RowKey
action selected(RowKey) = "studio.tool"
"#,
        r#"
ToolStrip(active_key: active, tools: [
    { id: 1u64, label: "Move", icon: null, shortcut: null, checked: null },
    { id: 2u64, label: "Rotate", icon: null, shortcut: null, checked: null },
    { id: 3u64, label: "Snap", icon: null, shortcut: null, checked: enabled },
]) {
    on activate(id) => emit selected(id)
}
"#,
        &[("enabled", false.into()), ("active", 1_u64.into())],
    );
    let [move_tool, rotate, toggle] = ["Move", "Rotate", "Snap"]
        .map(|label| labelled_role(&ui, label, Some(SemanticsRole::Button)));
    let baseline = AccessFrame::read(&ui);
    assert_eq!(baseline.node(toggle).toggled(), Some(Toggled::False));
    ui.pump_until_settled().unwrap();
    let active_color = ui.tree.style(move_tool).unwrap().background;
    let idle_color = ui.tree.style(rotate).unwrap().background;
    assert_ne!(active_color, idle_color);
    let actions = |ui: &mut FretTester, key| {
        let actions = ui.take_output().actions;
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { action, payload: Some(value), seat: SeatId::PRIMARY, .. }]
            if ui.store.action_interner().resolve(*action) == Some("studio.tool") && *value == UiValue::U64(key)),
            "{actions:?}"
        );
    };
    baseline.perform(&mut ui, toggle, Action::Click);
    actions(&mut ui, 3);
    assert_eq!(
        AccessFrame::read(&ui).node(toggle).toggled(),
        Some(Toggled::False)
    );
    click(&mut ui, rotate);
    actions(&mut ui, 2);
    let point = center(&ui, rotate);
    move_to(&mut ui, point, [0.0, 0.0]);
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.style(move_tool).unwrap().background, active_color);
    assert_eq!(ui.tree.style(rotate).unwrap().background, idle_color);
    let active = ui.store.path("active");
    let enabled = ui.store.path("enabled");
    assert!(ui.store.set(active, 2_u64.into()));
    assert!(ui.store.set(enabled, true.into()));
    tick(&mut ui);
    assert_eq!(
        AccessFrame::read(&ui).node(toggle).toggled(),
        Some(Toggled::True)
    );
    // Compare the same settled endpoints as the baseline after the 90ms fill transition.
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.style(rotate).unwrap().background, active_color);
    assert_eq!(ui.tree.style(move_tool).unwrap().background, idle_color);
    assert!(ui.take_output().actions.is_empty());
}

#[test]
fn narrow_rtl_dock_reveals_the_last_tab_and_preserves_the_insertion_edge_on_close_veto() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern active: RowKey?
action close_tab(RowKey)
"#,
        r#"
DockTabBar(
    active <=> active,
    tabs: [
    { id: 1u64, label: "Scene overview" },
    { id: 2u64, label: "Material library" },
    { id: 3u64, label: "Animation", closable: true, reorder_target: .Before },
],
    w: 184px,
) {
    on close(key: key) => emit close_tab(key)
}
"#,
        &[("active", 1_u64.into())],
    );

    let first = labelled_role(&ui, "Scene overview", Some(SemanticsRole::Tab));
    let last = labelled_role(&ui, "Animation", Some(SemanticsRole::Tab));
    let viewport = part(&ui, "viewport");
    assert!(ui.tree.scroll_limit(viewport)[0] > 0.0);
    assert!(ui.tree.set_focus_in(ui.root(), first));
    press(&mut ui, KeyCode::End);
    assert_eq!(ui.tree.focused(), Some(last));
    let tab_bounds = ui.tree.bounds(last).unwrap();
    let visible = ui.tree.visual_bounds(last).unwrap();
    assert!((visible.width - tab_bounds.width).abs() <= 1.0);
    let write = commit(&mut ui, "active");
    assert!(super::reject(&mut ui, &write));
    tick(&mut ui);
    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    tick(&mut ui);
    assert_eq!(ui.tree.focused(), Some(last));
    let tab_bounds = ui.tree.visual_bounds(last).unwrap();
    let marker = ui
        .tree
        .children(last)
        .iter()
        .copied()
        .find(|&child| {
            ui.tree
                .bounds(child)
                .is_some_and(|bounds| bounds.width == 2.0)
        })
        .expect("2px reorder marker");
    let bounds = ui.tree.visual_bounds(marker).unwrap();
    assert!(
        (bounds.x + bounds.width - tab_bounds.x - tab_bounds.width).abs() <= 1.0,
        "marker {bounds:?}, tab {tab_bounds:?}"
    );
    let hit = ui
        .tree
        .hit_test(ui.root(), [bounds.x + 1.0, bounds.y + 2.0]);
    assert!(hit.is_some());
    assert_ne!(hit, Some(marker));
    let close_button = labelled_role(&ui, "Close Animation", Some(SemanticsRole::Button));
    click(&mut ui, close_button);
    assert!(ui.take_output().actions.iter().any(|action| matches!(action,
        UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("close_tab"))));
    tick(&mut ui);
    let native = AccessFrame::read(&ui);
    assert_eq!(native.node(first).is_selected(), Some(true));
    assert_eq!(native.node(last).is_selected(), Some(false));
    assert_eq!(
        labelled_role(&ui, "Animation", Some(SemanticsRole::Tab)),
        last
    );
}

#[test]
fn compact_locale_matrix_reaches_the_clipped_dock_action_by_keyboard() {
    #[cfg(feature = "golden")]
    let mut sheet = crate::matrix_capture::Sheet::default();
    for (locale, title, first, last, close, search) in [
        (
            "de",
            "Arbeitsbereich",
            "Übersicht",
            "Materialeigenschaften bearbeiten",
            "Material schließen",
            "Objekte suchen",
        ),
        (
            "zh",
            "工作区",
            "概览",
            "材质属性与光照参数设置",
            "关闭材质",
            "搜索对象",
        ),
        (
            "ar",
            "مساحة العمل",
            "نظرة عامة",
            "تحرير خصائص المواد والإضاءة",
            "إغلاق المادة",
            "البحث عن العناصر",
        ),
    ] {
        let rtl = locale == "ar";
        for width in [260, 280] {
            for scale in [1.25, 1.5] {
                let body = format!(
                    r#"col(w:{width}dp, h:220dp, gap:10dp,bg:$StudioTokens.surface.panel, color:$StudioTokens.text.primary) @theme(apply:compact) {{
                    row(w:100%,pad_start:8dp,pad_end:8dp,pad_top:6dp) {{ text("{title}",key:"compact_title",w:1fr,truncate:true,font_size:0.9rem,font_weight:600, selectable:false) }}
                    DockTabBar(active <=> active, w:100%, h:52dp, tabs:[{{id:1u64,label:"{first}"}},{{id:3u64,label:"{search}"}},{{id:4u64,label:"{title}"}},{{id:2u64,label:"{last}",closable:true,close_label:"{close}"}}]) {{
                        on close(key:key) => emit close_tab(key)
                    }}
                    WorkbenchOutliner(mode:.Inline,label:"{first}",search_label:"{search}",items:[{{id:1u64,label:"{title}"}}],h:90dp)
                }}"#
                );
                let mut ui = mount(
                    r#"import "@fret_ui/studio"
import { compact } from "@fret_ui/studio/themes"
extern active: RowKey?
action close_tab(RowKey)"#,
                    &body,
                    &[("active", 1_u64.into())],
                );
                ui.store.set_system_locale(
                    Some(locale),
                    if rtl { Direction::Rtl } else { Direction::Ltr },
                );
                let size = [width as f32 * scale + 24., 220. * scale + 24.];
                let env = SurfaceEnvironment::new(ViewportMetrics::new(size), 96. * scale, scale)
                    .with_hud_scale(scale)
                    .with_font_scale(2.);
                ui.set_viewport(env.viewport);
                ui.set_environment(env);
                let matrix_fonts = std::env::var_os("FRET_MATRIX_FONTS");
                if let Some(fonts) = &matrix_fonts {
                    let paths: Vec<_> = std::env::split_paths(fonts).collect();
                    assert!(
                        !paths.is_empty(),
                        "FRET_MATRIX_FONTS was set but contained no font paths"
                    );
                    for path in paths {
                        assert!(
                            !path.as_os_str().is_empty(),
                            "FRET_MATRIX_FONTS contains an empty path entry"
                        );
                        let bytes = std::fs::read(&path).unwrap_or_else(|err| {
                            panic!(
                                "failed to read FRET_MATRIX_FONTS entry {}: {err}",
                                path.display()
                            )
                        });
                        let faces = ui.text_cache().register_font_bytes(&bytes);
                        assert!(
                            faces > 0,
                            "FRET_MATRIX_FONTS entry {} registered 0 font faces",
                            path.display()
                        );
                    }
                }
                tick(&mut ui);
                let viewport = super::keyed(&ui, "dock_strip");
                let tab = labelled_role(&ui, last, Some(SemanticsRole::Tab));
                assert_eq!(ui.tree.resolved_layout_direction(tab).is_rtl(), rtl);
                assert!(ui.tree.scroll_limit(viewport)[0].abs() > 0.0);
                press(&mut ui, KeyCode::Tab);
                press(&mut ui, KeyCode::End);
                ui.pump(Duration::from_millis(200)).unwrap();
                if matrix_fonts.is_some() {
                    let glyphs = ui.draw_list().glyphs();
                    assert!(
                        !glyphs.is_empty(),
                        "locale={locale} width={width} scale={scale}: expected drawn glyphs with FRET_MATRIX_FONTS configured"
                    );
                    assert!(
                        glyphs.iter().all(|g| g.key.glyph_id != 0),
                        "locale={locale} width={width} scale={scale}: found .notdef glyph(s) ({}/{}) with FRET_MATRIX_FONTS configured",
                        glyphs.iter().filter(|g| g.key.glyph_id == 0).count(),
                        glyphs.len()
                    );
                }
                assert_eq!(ui.tree.focused(), Some(tab));
                assert!(
                    ui.tree
                        .pseudo_state(tab)
                        .contains(PseudoState::FOCUS_VISIBLE)
                );
                let ring = ui.tree.style(tab).unwrap().decoration.unwrap();
                assert!(ring.ring_width > 0. && ring.ring_offset + ring.ring_width <= 0.);
                let bounds = ui.tree.bounds(tab).unwrap();
                let visible = ui.tree.visual_bounds(tab).unwrap();
                assert!(
                    (visible.width - bounds.width).abs() < 1.0
                        && (visible.height - bounds.height).abs() < 1.0,
                    "{locale} {bounds:?} {visible:?}"
                );
                let neighbor = labelled_role(&ui, title, Some(SemanticsRole::Tab));
                let clip = ui.tree.visual_bounds(viewport).unwrap();
                let header = ui
                    .tree
                    .visual_bounds(super::keyed(&ui, "compact_title"))
                    .unwrap();
                let dock = ui.tree.visual_bounds(super::keyed(&ui, "tabs")).unwrap();
                for id in [tab, neighbor] {
                    let rect = ui.tree.visual_bounds(id).unwrap();
                    assert!(
                        rect.x >= clip.x - 1. && rect.x + rect.width <= clip.x + clip.width + 1.,
                        "{locale} {rect:?} {clip:?}"
                    );
                    assert!(
                        rect.width >= 100.
                            && (ui.tree.bounds(id).unwrap().width - rect.width).abs() < 1.
                    );
                    assert!(
                        rect.x >= dock.x + 2. && rect.x + rect.width <= dock.x + dock.width - 2.
                    );
                }
                assert!(
                    header.x >= dock.x + 4. && header.x + header.width <= dock.x + dock.width - 4.
                );
                let native = AccessFrame::read(&ui);
                assert_eq!(native.node(neighbor).label(), Some(title));
                assert_eq!(native.node(tab).label(), Some(last));
                let action = labelled_role(&ui, close, Some(SemanticsRole::Button));
                assert_eq!(native.node(action).label(), Some(close));
                #[cfg(feature = "golden")]
                if width == 280 && scale == 1.5 {
                    sheet.push(&mut ui);
                }
                let write = commit(&mut ui, "active");
                assert!(super::reject(&mut ui, &write));
                tick(&mut ui);
                click(&mut ui, action);
                assert!(
                    matches!(ui.take_output().actions.as_slice(),[UiAction::Trigger{action,payload:Some(UiValue::U64(2)),..}] if ui.store.action_interner().resolve(*action)==Some("close_tab"))
                );
            }
        }
    }
    #[cfg(feature = "golden")]
    sheet.save("studio-compact-i18n-t19.png", 3);
}

fn premultiply_rgba(c: Color) -> [f32; 4] {
    [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
}

/// Porter-Duff source-over for premultiplied linear RGBA samples.
fn composite_premul(src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let inv = 1.0 - src[3];
    [
        src[0] + dst[0] * inv,
        src[1] + dst[1] * inv,
        src[2] + dst[2] * inv,
        src[3] + dst[3] * inv,
    ]
}

fn sample_motion_premul(
    ui: &mut FretTester,
    id: fret_core::NodeId,
    prop: fret_core::behaviors::MotionProperty,
    fallback: Color,
) -> [f32; 4] {
    ui.tree
        .motion_sample(id, prop)
        .unwrap_or_else(|| premultiply_rgba(fallback))
}

fn wcag_contrast_premul(fg: [f32; 4], bg: [f32; 4], backdrop: [f32; 4]) -> f32 {
    let surface = composite_premul(bg, backdrop);
    let ink = composite_premul(fg, surface);
    let lum = |c: [f32; 4]| {
        let (r, g, b) = if c[3] > 0.0 {
            (c[0] / c[3], c[1] / c[3], c[2] / c[3])
        } else {
            (0.0, 0.0, 0.0)
        };
        0.2126_f32 * r + 0.7152_f32 * g + 0.0722_f32 * b
    };
    let lf = lum(ink);
    let lb = lum(surface);
    (lf.max(lb) + 0.05) / (lf.min(lb) + 0.05)
}

fn ancestor_backdrop(
    ui: &FretTester,
    node: fret_core::NodeId,
    root_surface: fret_core::NodeId,
) -> [f32; 4] {
    let mut chain = Vec::new();
    let mut cur = ui.tree.parent(node);
    while let Some(ancestor) = cur {
        chain.push(ancestor);
        if ancestor == root_surface {
            break;
        }
        cur = ui.tree.parent(ancestor);
    }
    let mut backdrop = [0.0_f32; 4];
    for ancestor in chain.into_iter().rev() {
        backdrop = composite_premul(
            premultiply_rgba(ui.tree.style(ancestor).unwrap().background),
            backdrop,
        );
    }
    assert!(
        backdrop[3] >= 0.999,
        "expected opaque backdrop, got {backdrop:?}"
    );
    backdrop
}

fn find_descendant(
    ui: &FretTester,
    root: fret_core::NodeId,
    pred: &impl Fn(fret_core::NodeId) -> bool,
) -> Option<fret_core::NodeId> {
    for &child in ui.tree.children(root) {
        if pred(child) {
            return Some(child);
        }
        if let Some(found) = find_descendant(ui, child, pred) {
            return Some(found);
        }
    }
    None
}

#[test]
fn tool_strip_selection_preserves_midframe_contrast() {
    use fret_core::behaviors::MotionProperty;

    const SAMPLES_MS: [u64; 9] = [0, 8, 16, 24, 32, 40, 56, 80, 120];
    const CAPTURE_MS: [u64; 4] = [0, 16, 40, 80];
    const THEMES: [&str; 4] = [
        "studio_dark",
        "studio_light",
        "studio_high_contrast",
        "slate_dark",
    ];
    #[cfg(feature = "cpu-golden")]
    let mut renderer = fret_test::golden::CpuGoldenRenderer::default();

    let translucent = wcag_contrast_premul(
        [1.0, 1.0, 1.0, 1.0],
        [0.3, 0.3, 0.3, 0.3],
        [0.0, 0.0, 0.0, 1.0],
    );
    assert!(
        (translucent - 3.0).abs() < 1e-4,
        "expected premultiplied contrast ~3.00:1, got {translucent:.4}"
    );

    let mut dips = Vec::new();
    let mut tool_samples = 0usize;
    let mut tool_min = f32::INFINITY;

    // 1. ToolStrip: sample trigger background and actual ToolCaption text leaf foreground.
    for theme in THEMES {
        let source = format!(
            r#"@fret(1)
import {{ StudioTokens, {theme} }} from "@fret_ui/studio/themes"
import {{ ToolStrip }} from "@fret_ui/studio"
extern active: RowKey?
export component Main() {{
    col(key: "root_surface", w: 100vw, h: 100vh, pad: 12dp, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary) @theme(apply: {theme}) {{
        ToolStrip(
            active_key: active,
            exclusive: true,
            tools: [
                {{id: 1u64, label: "Select", icon: null, shortcut: null, checked: null}},
                {{id: 2u64, label: "Move", icon: null, shortcut: null, checked: null}},
                {{id: 3u64, label: "Rotate", icon: null, shortcut: null, checked: null}},
            ],
        )
    }}
}}
"#
        );
        let blueprint = crate::package_fixtures::fixture(&source);
        let mut store = fret_data::DataStore::new();
        let active_path = store.path("active");
        let _ = store.set(active_path, 1_u64.into());
        let mut ui = FretTester::mount_with_store(
            blueprint,
            "Main",
            (320.0, 64.0),
            &fret_tooling::standard_tags(),
            store,
        )
        .unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        let old = labelled_role(&ui, "Select", Some(SemanticsRole::Button));
        let new = labelled_role(&ui, "Move", Some(SemanticsRole::Button));
        let old_leaf =
            find_descendant(&ui, old, &|n| ui.tree.text_content(n).is_some()).expect("Select leaf");
        let new_leaf =
            find_descendant(&ui, new, &|n| ui.tree.text_content(n).is_some()).expect("Move leaf");
        let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
        let backdrop = ancestor_backdrop(&ui, old, root_surface);
        let path = ui.store.path("active");
        assert!(ui.store.set(path, 2_u64.into()));
        let mut elapsed = 0_u64;
        for ms in SAMPLES_MS {
            ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
            elapsed = ms;
            #[cfg(feature = "cpu-golden")]
            if CAPTURE_MS.contains(&ms)
                && let Some(dir) = std::env::var_os("FRET_P31_CAPTURE_DIR")
            {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                renderer
                    .capture(&ui)
                    .unwrap()
                    .image
                    .save_png(&dir.join(format!("{theme}-ToolStrip-{ms:03}ms.png")))
                    .unwrap();
            }
            for (side, item, leaf) in [("old", old, old_leaf), ("new", new, new_leaf)] {
                let bg_fallback = ui.tree.style(item).unwrap().background;
                let fg_fallback = ui.tree.style(leaf).unwrap().text_color;
                let bg =
                    sample_motion_premul(&mut ui, item, MotionProperty::Background, bg_fallback);
                let fg =
                    sample_motion_premul(&mut ui, leaf, MotionProperty::TextColor, fg_fallback);
                let ratio = wcag_contrast_premul(fg, bg, backdrop);
                tool_samples += 1;
                tool_min = tool_min.min(ratio);
                if ratio < 4.5 {
                    dips.push(format!("{theme}/ToolStrip/{side}@{ms}ms={ratio:.2}"));
                }
            }
        }
    }
    assert_eq!(tool_samples, 72);

    // 2. ToggleButton round-trip (unchecked -> checked -> unchecked): trigger bg + icon leaf fg.
    let mut toggle_samples = 0usize;
    let mut toggle_min = f32::INFINITY;
    for theme in THEMES {
        let source = format!(
            r#"@fret(1)
import {{ Icons }} from "@fret_ui/icons"
import {{ StudioTokens, {theme} }} from "@fret_ui/studio/themes"
import {{ ToggleButton }} from "@fret_ui/studio"
extern checked: Bool
export component Main() {{
    col(key: "root_surface", w: 100vw, h: 100vh, pad: 12dp, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary) @theme(apply: {theme}) {{
        ToggleButton(label: "Wireframe", icon: $Icons.mesh, checked <=> checked)
    }}
}}
"#
        );
        let blueprint = crate::package_fixtures::fixture(&source);
        let mut store = fret_data::DataStore::new();
        let checked_path = store.path("checked");
        let _ = store.set(checked_path, false.into());
        let mut ui = FretTester::mount_with_store(
            blueprint,
            "Main",
            (120.0, 64.0),
            &fret_tooling::standard_tags(),
            store,
        )
        .unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        let trigger = labelled_role(&ui, "Wireframe", Some(SemanticsRole::Button));
        let icon_leaf = *ui
            .tree
            .children(trigger)
            .first()
            .expect("ToggleButton icon child");
        let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
        let backdrop = ancestor_backdrop(&ui, trigger, root_surface);
        for (step, target_checked) in [("to_checked", true), ("to_unchecked", false)] {
            let path = ui.store.path("checked");
            assert!(ui.store.set(path, target_checked.into()));
            let mut elapsed = 0_u64;
            for ms in SAMPLES_MS {
                ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
                elapsed = ms;
                if ms == 0 {
                    assert_eq!(
                        ui.tree.pseudo_state(trigger).contains(PseudoState::CHECKED),
                        target_checked,
                        "{theme} ToggleButton {step}: wrong CHECKED state at 0ms"
                    );
                    #[cfg(feature = "cpu-golden")]
                    if let Some(dir) = std::env::var_os("FRET_P31_CAPTURE_DIR") {
                        let dir = std::path::PathBuf::from(dir);
                        std::fs::create_dir_all(&dir).unwrap();
                        renderer
                            .capture(&ui)
                            .unwrap()
                            .image
                            .save_png(&dir.join(format!("{theme}-ToggleButton-{step}-000ms.png")))
                            .unwrap();
                    }
                }
                let bg_fallback = ui.tree.style(trigger).unwrap().background;
                let fg_fallback = ui.tree.style(icon_leaf).unwrap().text_color;
                let bg =
                    sample_motion_premul(&mut ui, trigger, MotionProperty::Background, bg_fallback);
                let fg = sample_motion_premul(
                    &mut ui,
                    icon_leaf,
                    MotionProperty::TextColor,
                    fg_fallback,
                );
                let ratio = wcag_contrast_premul(fg, bg, backdrop);
                toggle_samples += 1;
                toggle_min = toggle_min.min(ratio);
                if ratio < 4.5 {
                    dips.push(format!("{theme}/ToggleButton/{step}@{ms}ms={ratio:.2}"));
                }
            }
        }
    }
    assert_eq!(toggle_samples, 72);

    // 3. DevToolsToggle round-trip via public DevTools ("Box model": unchecked -> checked -> unchecked).
    let mut devtools_samples = 0usize;
    let mut devtools_min = f32::INFINITY;
    for theme in THEMES {
        let source = format!(
            r#"@fret(1)
import {{ StudioTokens, {theme} }} from "@fret_ui/studio/themes"
import {{ DevTools }} from "@fret_ui/studio"
export component Main() {{
    col(key: "root_surface", w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary) @theme(apply: {theme}) {{
        DevTools(w: 1fr, h: 1fr)
    }}
}}
"#
        );
        let blueprint = crate::package_fixtures::fixture(&source);
        let mut ui = FretTester::mount_with_store(
            blueprint,
            "Main",
            (480.0, 320.0),
            &fret_tooling::standard_tags(),
            fret_data::DataStore::new(),
        )
        .unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        let toggle = labelled_role(&ui, "Box model", Some(SemanticsRole::Button));
        let label_leaf = find_descendant(&ui, toggle, &|n| ui.tree.text_content(n).is_some())
            .expect("Box model text leaf");
        let root_surface = ui.tree.find_by_key(ui.root(), "root_surface").unwrap();
        let backdrop = ancestor_backdrop(&ui, toggle, root_surface);
        let point = center(&ui, toggle);
        for (step, target_checked) in [("to_checked", true), ("to_unchecked", false)] {
            down(&mut ui, point);
            up(&mut ui, point);
            move_to(&mut ui, point, [0.0, 0.0]);
            let mut elapsed = 0_u64;
            for ms in SAMPLES_MS {
                ui.pump(Duration::from_millis(ms - elapsed)).unwrap();
                elapsed = ms;
                if ms == 0 {
                    assert_eq!(
                        ui.tree.pseudo_state(toggle).contains(PseudoState::CHECKED),
                        target_checked,
                        "{theme} DevToolsToggle {step}: wrong CHECKED state at 0ms"
                    );
                    #[cfg(feature = "cpu-golden")]
                    if let Some(dir) = std::env::var_os("FRET_P31_CAPTURE_DIR") {
                        let dir = std::path::PathBuf::from(dir);
                        std::fs::create_dir_all(&dir).unwrap();
                        renderer
                            .capture(&ui)
                            .unwrap()
                            .image
                            .save_png(&dir.join(format!("{theme}-DevToolsToggle-{step}-000ms.png")))
                            .unwrap();
                    }
                }
                let bg_fallback = ui.tree.style(toggle).unwrap().background;
                let fg_fallback = ui.tree.style(label_leaf).unwrap().text_color;
                let bg =
                    sample_motion_premul(&mut ui, toggle, MotionProperty::Background, bg_fallback);
                let fg = sample_motion_premul(
                    &mut ui,
                    label_leaf,
                    MotionProperty::TextColor,
                    fg_fallback,
                );
                let ratio = wcag_contrast_premul(fg, bg, backdrop);
                devtools_samples += 1;
                devtools_min = devtools_min.min(ratio);
                if ratio < 4.5 {
                    dips.push(format!("{theme}/DevToolsToggle/{step}@{ms}ms={ratio:.2}"));
                }
            }
        }
    }
    assert_eq!(devtools_samples, 72);

    if std::env::var_os("FRET_P31_CAPTURE_DIR").is_some() {
        eprintln!(
            "p31-b-contrast-studio: tool_strip={tool_samples} min={tool_min:.2}, toggle_button={toggle_samples} min={toggle_min:.2}, devtools_toggle={devtools_samples} min={devtools_min:.2}"
        );
    }
    assert!(
        dips.is_empty(),
        "Studio mid-frame contrast below 4.5:1 ({} failure(s)): {dips:?}",
        dips.len()
    );
}

#[test]
fn toggle_button_checked_icon_switches_to_accent_ink() {
    let mut ui = mount(
        r#"
import { Icons } from "@fret_ui/icons"
import { ToggleButton } from "@fret_ui/studio"
extern checked: Bool
"#,
        r#"ToggleButton(label: "Wireframe", icon: $Icons.mesh, checked <=> checked)"#,
        &[("checked", false.into())],
    );
    ui.pump_until_settled().unwrap();
    let trigger = labelled_role(&ui, "Wireframe", Some(SemanticsRole::Button));
    let icon_leaf = ui.tree.children(trigger)[0];
    let unchecked_ink = ui.tree.node_foreground(icon_leaf);
    let path = ui.store.path("checked");
    assert!(ui.store.set(path, true.into()));
    tick(&mut ui);
    let checked_ink = ui.tree.node_foreground(icon_leaf);
    assert_eq!(
        unchecked_ink,
        fret_render::Color::from_srgb8(0xB4, 0xB4, 0xB4, 0xFF)
    );
    assert_eq!(
        checked_ink,
        fret_render::Color::from_srgb8(0x7C, 0xB4, 0xFF, 0xFF)
    );
}
