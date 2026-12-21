//! Shared reflection, 7-dimension verification, optical measurement, and proof capture helpers.

use std::{collections::BTreeSet, path::Path, sync::OnceLock, time::Duration};

use fret_compiler::{LibrarySymbol, MemoryPackageFs, Severity, compile_package_with_contracts};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, PseudoState,
    WakeDemand,
    layout::Direction,
    paint::PaintCache,
    semantics::{SemanticsFlags, SemanticsRole},
    text::TextContent,
};
use fret_data::asset::{AssetBytes, AssetProvider, AssetStatus};
use fret_render::{Color, DrawCmd, DrawList, QuadPaint, Rect};
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer};
use fret_tooling::oracle::{
    LayoutInput, LayoutIssueKind, LayoutPolicy, OracleStatus, OracleVerdict, WakeObservation,
    inspect_drawlist_focus, inspect_idle, inspect_layout_in_viewport,
};
use fret_ui_assets::BuiltinAssetProvider;

use crate::craft_harness::{assert_layout_clean, key_down, only, required_bounds, save_capture};

mod app_matrix;
mod break_ui_stress;
mod catalogs;
mod game_hud_matrix;
mod optical_craft;
mod optical_probe;
mod studio_matrix;
mod ux_craft_oracles;

pub(crate) use optical_probe::{assert_optical_centered, assert_square_icon_button};

fn builtin_package_fs() -> &'static MemoryPackageFs {
    static FS: OnceLock<MemoryPackageFs> = OnceLock::new();
    FS.get_or_init(|| {
        let mut provider = BuiltinAssetProvider::new();
        let mut fs = MemoryPackageFs::new();
        for pkg in &provider.manifest().packages {
            let root = match pkg.package_id.as_str() {
                "@fret_ui/app" => "fret-ui-app",
                "@fret_ui/game" => "fret-ui-game",
                "@fret_ui/hud_recipes" => "recipes/hud",
                "@fret_ui/icons" => "fret-ui-icons",
                "@fret_ui/stories" => "stories",
                "@fret_ui/studio" => "fret-ui-studio",
                _ => continue,
            };
            for asset in &pkg.assets {
                let Some(rel) = asset.uri.strip_prefix(&format!("{}/", pkg.package_id)) else {
                    continue;
                };
                if let AssetStatus::Ready {
                    bytes: AssetBytes::Static(bytes),
                    ..
                } = provider.fetch(&asset.uri)
                {
                    let path = format!("{root}/{rel}");
                    if let Ok(text) = std::str::from_utf8(bytes) {
                        fs.insert_text(path, text);
                    } else {
                        fs.insert_bytes(path, bytes.to_vec());
                    }
                }
            }
        }
        fs
    })
}

/// Reflects every exported component name exposed by an official library package facade.
pub(crate) fn reflected_exported_components(package_dir: &str) -> BTreeSet<String> {
    let output = compile_package_with_contracts(
        builtin_package_fs(),
        package_dir,
        None,
        &Default::default(),
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{package_dir}: compile errors during reflection: {:?}",
        output.diagnostics
    );
    let snapshot = output
        .library_api_snapshot
        .unwrap_or_else(|| panic!("missing library_api_snapshot for {package_dir}"));
    snapshot
        .exports
        .values()
        .flat_map(|table| table.iter())
        .filter_map(|(name, symbol)| {
            matches!(symbol, LibrarySymbol::Component { .. }).then_some(name.clone())
        })
        .collect()
}

/// Enforces bidirectional parity between a reflected package's exported components
/// and the test suite's explicitly accounted component catalog.
#[track_caller]
pub(crate) fn assert_bidirectional_catalog(
    package_dir: &str,
    exercised: &[&str],
    auxiliary: &[&str],
) {
    let reflected = reflected_exported_components(package_dir);
    assert!(
        !reflected.is_empty(),
        "{package_dir}: expected non-empty reflected component catalog"
    );
    let mut accounted = BTreeSet::new();
    for &name in exercised.iter().chain(auxiliary.iter()) {
        assert!(
            accounted.insert(name.to_owned()),
            "{package_dir}: duplicate component {name:?} in completeness catalog"
        );
    }
    let missing: Vec<_> = reflected.difference(&accounted).cloned().collect();
    let stale: Vec<_> = accounted.difference(&reflected).cloned().collect();
    assert!(
        missing.is_empty(),
        "{package_dir}: exported components missing from completeness catalog: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "{package_dir}: stale catalog entries no longer exported: {stale:?}"
    );
}

/// Verifies every canonical `en.ftl` key in an official package exists in `fr.ftl` and `de.ftl`.
#[track_caller]
pub(crate) fn assert_locale_catalog_key_parity(package_id: &str) {
    let keys = |lang: &str| -> BTreeSet<String> {
        let uri = format!("{package_id}/locales/{lang}.ftl");
        let source = crate::package_fixtures::source(&uri);
        source
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start();
                if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with(' ') {
                    return None;
                }
                let (key, _) = line.split_once('=')?;
                Some(key.trim().to_owned())
            })
            .collect()
    };
    let en = keys("en");
    assert!(!en.is_empty(), "{package_id}: empty en.ftl");
    for lang in ["fr", "de"] {
        let target = keys(lang);
        let missing: Vec<_> = en.difference(&target).cloned().collect();
        let extra: Vec<_> = target.difference(&en).cloned().collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{package_id}/{lang}.ftl key drift: missing={missing:?} extra={extra:?}"
        );
    }
}

pub(crate) fn switch_locale(ui: &mut FretTester, locale: &str, dir: Direction) {
    ui.store.set_localizer(None);
    ui.store.set_system_locale(Some(locale), dir);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.root_locale(), Some(locale));
}

pub(crate) fn press_key(ui: &mut FretTester, code: KeyCode) {
    key_down(ui, code);
    ui.pump(Duration::from_millis(16)).unwrap();
}

pub(crate) fn press_key_up(ui: &mut FretTester, code: KeyCode) {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(code.clone(), Modifiers::default()),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(code, Modifiers::default()),
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

pub(crate) fn pointer_center(ui: &FretTester, node: NodeId) -> [f32; 2] {
    let rect = required_bounds(ui, node);
    [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
}

pub(crate) fn hover_node(ui: &mut FretTester, node: NodeId) {
    let point = pointer_center(ui, node);
    ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 0.0],
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

pub(crate) fn pointer_down_on(ui: &mut FretTester, node: NodeId) {
    let point = pointer_center(ui, node);
    ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 0.0],
    });
    ui.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

pub(crate) fn pointer_up_on(ui: &mut FretTester, node: NodeId) {
    let point = pointer_center(ui, node);
    ui.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

pub(crate) fn pointer_leave(ui: &mut FretTester) {
    ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [-10.0, -10.0],
        delta: [0.0, 0.0],
    });
    ui.pump(Duration::from_millis(16)).unwrap();
}

fn draw_signature(list: &DrawList) -> (Vec<DrawCmd>, Vec<Option<QuadPaint>>) {
    let paints = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad { paint, .. } => {
                Some(paint.and_then(|id| list.quad_paint(id).copied()))
            }
            _ => None,
        })
        .collect();
    (list.commands().to_vec(), paints)
}

/// Tabs forward until `target` (or a descendant) receives focus_visible,
/// then asserts `FRT-RT-009` DrawList focus indicator visibility.
#[track_caller]
pub(crate) fn assert_tab_focus_ring(
    ui: &mut FretTester,
    target: NodeId,
    viewport: [u32; 2],
    backdrop: Color,
    context: &str,
) {
    let resting = ui.draw_list().clone();
    let mut reached = false;
    for _ in 0..48 {
        press_key(ui, KeyCode::Tab);
        if let Some(focused) = ui.tree.focused()
            && std::iter::successors(Some(focused), |&n| ui.tree.parent(n)).any(|n| n == target)
        {
            reached = true;
            break;
        }
    }
    assert!(reached, "{context}: Tab never reached {target:?}");
    assert!(
        ui.tree.focus_visible(),
        "{context}: focus_visible not set after Tab"
    );
    let focused_draw = ui.draw_list().clone();
    let finding = inspect_drawlist_focus(
        &ui.tree,
        ui.root(),
        Rect::new(0.0, 0.0, viewport[0] as f32, viewport[1] as f32),
        &resting,
        &focused_draw,
        &PaintCache::new(),
        backdrop,
    )
    .unwrap_or_else(|| panic!("{context}: inspect_drawlist_focus returned None"));
    assert_eq!(
        finding.verdict,
        OracleVerdict::Pass,
        "{context}: focus ring check failed: {finding:?}"
    );
    assert_eq!(
        finding.status,
        OracleStatus::Enforced,
        "{context}: focus ring check not enforced: {finding:?}"
    );
}

/// Checks distinct visual paint transitions on hover & press (including QuadPaint borders),
/// plus non-interactivity and distinct visual styling on disabled sibling controls.
#[track_caller]
pub(crate) fn assert_hover_press_disabled(
    ui: &mut FretTester,
    enabled: NodeId,
    disabled: NodeId,
    context: &str,
) {
    pointer_leave(ui);
    let resting_sig = draw_signature(ui.draw_list());
    let enabled_rest_bg = ui.tree.style(enabled).unwrap().background;
    let enabled_rest_border = ui.tree.style(enabled).unwrap().border_color;
    let enabled_rest_opacity = ui.tree.style(enabled).unwrap().opacity;

    hover_node(ui, enabled);
    let hover_pseudo = ui.tree.pseudo_state(enabled);
    let hover_sig = draw_signature(ui.draw_list());
    assert!(
        hover_pseudo.contains(PseudoState::HOVERED),
        "{context}: enabled control did not enter :hover"
    );
    assert_ne!(
        resting_sig, hover_sig,
        "{context}: hover produced no visual DrawList/QuadPaint delta"
    );

    pointer_down_on(ui, enabled);
    let pressed_pseudo = ui.tree.pseudo_state(enabled);
    let pressed_sig = draw_signature(ui.draw_list());
    assert!(
        pressed_pseudo.contains(PseudoState::ACTIVE),
        "{context}: enabled control did not enter :pressed"
    );
    assert_ne!(
        hover_sig, pressed_sig,
        "{context}: press produced no visual DrawList/QuadPaint delta from hover"
    );
    pointer_up_on(ui, enabled);
    pointer_leave(ui);

    assert!(
        ui.tree
            .semantic_flags(disabled)
            .contains(SemanticsFlags::DISABLED)
            || ui
                .tree
                .pseudo_state(disabled)
                .contains(PseudoState::DISABLED),
        "{context}: disabled control missing disabled state"
    );
    let disabled_style = ui.tree.style(disabled).unwrap();
    let disabled_fg = ui.tree.node_foreground(disabled);
    let enabled_fg = ui.tree.node_foreground(enabled);
    let distinct = disabled_style.opacity != enabled_rest_opacity
        || disabled_style.background != enabled_rest_bg
        || disabled_style.border_color != enabled_rest_border
        || disabled_fg != enabled_fg;
    assert!(
        distinct,
        "{context}: disabled control has no distinct visual treatment"
    );
    let before_disabled_sig = draw_signature(ui.draw_list());
    pointer_down_on(ui, disabled);
    assert!(
        !ui.tree.pseudo_state(disabled).contains(PseudoState::ACTIVE),
        "{context}: disabled control accepted :pressed"
    );
    pointer_up_on(ui, disabled);
    assert_eq!(
        before_disabled_sig,
        draw_signature(ui.draw_list()),
        "{context}: clicking disabled control mutated paint"
    );
    pointer_leave(ui);
}

/// Asserts that all interactive nodes in the surface have non-empty accessible role & name.
#[track_caller]
pub(crate) fn assert_interactive_a11y_roles_and_names(ui: &FretTester, context: &str) {
    let mut interactive_count = 0usize;
    for node in ui.tree.node_ids() {
        if !ui.tree.is_painted(node) {
            continue;
        }
        let Some(sem) = ui.tree.semantic_node(node) else {
            continue;
        };
        let is_interactive = matches!(
            sem.role,
            SemanticsRole::Button
                | SemanticsRole::CheckBox
                | SemanticsRole::Switch
                | SemanticsRole::RadioButton
                | SemanticsRole::Slider
                | SemanticsRole::Tab
                | SemanticsRole::ComboBox
                | SemanticsRole::TextInput
                | SemanticsRole::SearchBox
                | SemanticsRole::MenuItem
                | SemanticsRole::Link
        );
        if !is_interactive {
            continue;
        }
        interactive_count += 1;
        let has_name = sem
            .label
            .as_deref()
            .is_some_and(|label| !label.trim().is_empty())
            || sem.labelled_by.is_some();
        assert!(
            has_name,
            "{context}: interactive node {node:?} ({:?}, key={:?}) has empty accessible name",
            sem.role,
            ui.tree.key(node)
        );
        let bounds = required_bounds(ui, node);
        assert!(
            bounds.width >= 8.0 && bounds.height >= 8.0,
            "{context}: interactive node {node:?} ({:?}) collapsed to {bounds:?}",
            sem.label
        );
    }
    assert!(
        interactive_count > 0,
        "{context}: expected at least one painted interactive control"
    );
}

/// Verifies concentric corner radii (`FRT-RT-006`) across the entire laid-out surface.
#[track_caller]
pub(crate) fn assert_concentric_radii_clean(
    ui: &mut FretTester,
    viewport: [u32; 2],
    scale: f32,
    context: &str,
) {
    let root = ui.root();
    let (tree, text) = ui.tree_and_text_cache();
    let inspection = inspect_layout_in_viewport(
        LayoutInput {
            tree,
            root,
            source: None,
            text,
            text_scale: scale,
            policy: LayoutPolicy::Preview,
        },
        Rect::new(0.0, 0.0, viewport[0] as f32, viewport[1] as f32),
    );
    let failures: Vec<_> = inspection
        .issues
        .iter()
        .filter(|issue| matches!(issue.kind, LayoutIssueKind::ConcentricRadius { .. }))
        .map(|issue| {
            (
                issue.node,
                tree.key(issue.node),
                &issue.kind,
                &issue.finding.measurements,
            )
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{context}: concentric radius violations (FRT-RT-006): {failures:?}"
    );
}

/// Asserts that a settled surface parks both tree wake demand and base controller timers.
#[track_caller]
pub(crate) fn assert_wake_parked(ui: &mut FretTester, context: &str) {
    let root = ui.root();
    // Mirror `UiSurfaceRuntime::begin_step` by admitting queued animation-frame requests before
    // each bounded settle step; infinite timers or redraw loops will stay unparked and fail below.
    for _ in 0..16 {
        ui.tree.admit_anim_frame_requests(root);
        ui.pump_until_settled().unwrap();
        let now_ns = ui.tree.frame_monotonic_ns();
        let tree_demand = ui.tree.surface_wake_demand(root, now_ns).demand;
        let base_demand = ui
            .base
            .surface_timer_wake_demand(&ui.tree, root, now_ns)
            .demand;
        match tree_demand.combine(base_demand) {
            WakeDemand::Parked => break,
            WakeDemand::OneShotDeadline { deadline_ns }
                if deadline_ns.saturating_sub(now_ns) <= 1_000_000_000 =>
            {
                let delta = deadline_ns
                    .saturating_sub(now_ns)
                    .saturating_add(16_000_000);
                ui.tree.admit_anim_frame_requests(root);
                ui.pump(Duration::from_nanos(delta)).unwrap();
            }
            _ => break,
        }
    }
    let now_ns = ui.tree.frame_monotonic_ns();
    let tree_wake = ui.tree.surface_wake_demand(root, now_ns);
    let snapshot = ui.tree.surface_wake_snapshot(root, now_ns);
    assert_eq!(
        tree_wake.demand,
        WakeDemand::Parked,
        "{context}: UiTree wake demand did not park: {tree_wake:?} (now={now_ns}, snapshot={snapshot:?})"
    );
    let base_wake = ui.base.surface_timer_wake_demand(&ui.tree, root, now_ns);
    assert_eq!(
        base_wake.demand,
        WakeDemand::Parked,
        "{context}: BaseRuntime timer wake demand did not park: {base_wake:?}"
    );
    let prev = WakeObservation::capture(&ui.tree, root, false, false);
    let frame = ui.pump(Duration::from_millis(50)).unwrap();
    let idle = WakeObservation::capture(&ui.tree, root, frame.repainted, false);
    let finding = inspect_idle(&prev, idle);
    assert_eq!(
        finding.verdict,
        OracleVerdict::Pass,
        "{context}: FRT-RT-008 idle wake leak: {finding:?}"
    );
}

#[track_caller]
pub(crate) fn assert_text_present(ui: &FretTester, caption: &str, context: &str) {
    let found = ui.tree.node_ids().any(|id| {
        ui.tree.is_painted(id)
            && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == caption)
            && ui
                .tree
                .visual_bounds(id)
                .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
    });
    assert!(found, "{context}: missing painted text {caption:?}");
}

#[track_caller]
pub(crate) fn assert_no_plain_text(ui: &FretTester, forbidden: &[&str], context: &str) {
    for node in ui.tree.node_ids() {
        if !ui.tree.is_painted(node) {
            continue;
        }
        if let Some(TextContent::Plain(text)) = ui.tree.text_content(node) {
            for &word in forbidden {
                assert_ne!(
                    text, word,
                    "{context}: untranslated fallback text {word:?} leaked on {node:?}"
                );
            }
        }
    }
}

/// Saves a proof PNG when `FRET_P54_W2_PROOF_DIR` is configured in the environment.
pub(crate) fn maybe_save_proof_png(ui: &mut FretTester, filename: &str) {
    let Some(dir) = std::env::var_os("FRET_P54_W2_PROOF_DIR") else {
        return;
    };
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let capture = CpuGoldenRenderer::default().capture(ui).unwrap();
    save_capture(&capture.image, &dir.join(filename));
}

pub(crate) fn find_button(ui: &FretTester, label: &str) -> NodeId {
    only(
        ui,
        Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
    )
}

pub(crate) fn assert_clean_at(ui: &mut FretTester, viewport: [u32; 2], scale: f32, context: &str) {
    assert_layout_clean(ui, viewport, scale, context);
}
