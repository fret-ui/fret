//! Shared reflection, 7-dimension verification, optical measurement, and proof capture helpers.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
    time::Duration,
};

use fret_compiler::{LibrarySymbol, MemoryPackageFs, Severity, compile_package_with_contracts};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, PseudoState,
    UiAction, UiValue, WakeDemand,
    layout::Direction,
    paint::PaintCache,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
    text::TextContent,
};
use fret_data::asset::{AssetBytes, AssetProvider, AssetStatus, PackageRoots};
use fret_render::{Color, DrawCmd, GlyphRunSource, PixelSnap, QuadPaint, Rect};
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer, test_support::package_fixture};
use fret_tooling::{
    oracle::{
        LayoutInput, LayoutIssueKind, LayoutPolicy, OracleStatus, OracleVerdict, WakeObservation,
        inspect_drawlist_focus, inspect_idle, inspect_layout_in_viewport,
    },
    project::EmbeddedPackages,
};
use fret_ui_assets::BuiltinAssetProvider;

use crate::craft_harness::{
    SceneBuilder, assert_layout_with_truncation_allowlist, key_down, only, paint_commands,
    rects_overlap, required_bounds, save_capture,
};

mod app_matrix;
mod break_ui_stress;
mod catalogs;
mod game_hud_matrix;
mod optical_craft;
mod optical_probe;
mod studio_matrix;
mod ux_craft_oracles;

pub(crate) use catalogs::ExecutedCoverage;
pub(crate) use optical_probe::{
    assert_optical_centered, assert_square_icon_button, measure_text_node_ink,
};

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

struct ArabicOverlayProvider {
    inner: BuiltinAssetProvider,
    overlays: BTreeMap<String, Vec<u8>>,
}

impl AssetProvider for ArabicOverlayProvider {
    fn package_roots(&self) -> &PackageRoots {
        self.inner.package_roots()
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        if let Some(bytes) = self.overlays.get(uri) {
            return AssetStatus::Ready {
                bytes: AssetBytes::Shared(bytes.clone().into()),
                rev: 1,
            };
        }
        self.inner.fetch(uri)
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        if self.overlays.contains_key(uri) {
            return Some(1);
        }
        self.inner.revision(uri)
    }
}

/// Compiles and mounts `Scene` against an in-memory `EmbeddedPackages` snapshot augmented with
/// real compiled Arabic (`ar.ftl`) locale catalogs for each requested package, enabling true
/// live same-mount `en -> fr -> de -> ar` switching over `I18nCatalog`.
#[track_caller]
pub(crate) fn mount_with_arabic_catalogs(
    source: &str,
    package_overrides: &[(&str, &[(&str, &str)])],
    viewport: [u32; 2],
) -> FretTester {
    let mut overlays = BTreeMap::<String, Vec<u8>>::new();
    let mut extra_uris = Vec::<String>::new();
    for &(package_id, overrides) in package_overrides {
        let manifest_uri = format!("{package_id}/fret.toml");
        let manifest = crate::package_fixtures::source(&manifest_uri).replace(
            r#"locales = ["fr", "de"]"#,
            r#"locales = ["fr", "de", "ar"]"#,
        );
        assert!(
            manifest.contains(r#""ar""#),
            "{manifest_uri}: failed to register in-memory \"ar\" locale in manifest"
        );
        overlays.insert(manifest_uri, manifest.into_bytes());

        let en_uri = format!("{package_id}/locales/en.ftl");
        let override_map: BTreeMap<&str, &str> = overrides.iter().copied().collect();
        let ar_ftl = crate::package_fixtures::source(&en_uri)
            .lines()
            .map(|line| {
                if let Some((key, _)) = line.split_once(" = ")
                    && let Some(&arabic) = override_map.get(key.trim())
                {
                    return format!("{} = {arabic}", key.trim());
                }
                line.to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let ar_uri = format!("{package_id}/locales/ar.ftl");
        overlays.insert(ar_uri.clone(), ar_ftl.into_bytes());
        extra_uris.push(ar_uri);
    }

    let inner = BuiltinAssetProvider::new();
    let mut all_paths: Vec<String> = inner
        .manifest()
        .packages
        .iter()
        .flat_map(|pkg| pkg.assets.iter().map(|entry| entry.uri.clone()))
        .collect();
    all_paths.extend(extra_uris);

    let mut provider = ArabicOverlayProvider { inner, overlays };
    let packages = EmbeddedPackages::new(
        Path::new("registry"),
        &mut provider,
        all_paths.iter().map(String::as_str),
    )
    .expect("build EmbeddedPackages with in-memory Arabic locale overlays");
    let blueprint = package_fixture::load_fixture(&packages, source, &[])
        .unwrap_or_else(|err| panic!("load Arabic-overlay fixture: {err:?}"));
    let compiled = blueprint
        .compile(crate::package_fixtures::standard_tags())
        .unwrap_or_else(|err| panic!("compile Arabic-overlay fixture: {err:?}"));
    SceneBuilder::from_compiled(compiled, viewport).mount()
}

pub(crate) fn switch_locale(ui: &mut FretTester, locale: &str, dir: Direction) {
    ui.store.set_localizer(None);
    ui.store.set_system_locale(Some(locale), dir);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(ui.tree.root_locale(), Some(locale));
    assert_eq!(ui.tree.resolved_layout_direction(ui.root()), dir);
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

/// Captures paint commands scoped strictly to the visual footprint of `target` so unrelated
/// regions on the surface cannot mask or falsify hover/press visual transitions.
#[derive(Debug, PartialEq)]
struct NodePaintSignature {
    bg: Color,
    border: Color,
    opacity: f32,
    fg: Color,
    quads: Vec<(Rect, Color, Option<QuadPaint>, f32)>,
    glyph_colors: Vec<Color>,
}

fn target_paint_signature(ui: &FretTester, target: NodeId) -> NodePaintSignature {
    let bounds = required_bounds(ui, target);
    let style = ui.tree.style(target).unwrap();
    let list = ui.draw_list();
    let mut quads = Vec::new();
    let mut glyph_colors = Vec::new();
    for (cmd, world) in paint_commands(ui) {
        match *cmd {
            DrawCmd::SdfQuad {
                bounds: local,
                fill,
                paint,
                opacity,
                ..
            } => {
                let world_rect = world.bounds(local);
                if rects_overlap(world_rect, bounds, 0.0) {
                    let qp = paint.and_then(|id| list.quad_paint(id).copied());
                    quads.push((world_rect, fill, qp, opacity));
                }
            }
            DrawCmd::GlyphRun {
                source:
                    GlyphRunSource::Text { start, count } | GlyphRunSource::PrivateText { start, count },
                color,
                ..
            } => {
                let slice = &list.glyphs()[start as usize..(start + count) as usize];
                let overlaps = slice.iter().any(|g| {
                    let [gx, gy] = world.point([g.x, g.y]);
                    gx >= bounds.x - 1.0
                        && gx <= bounds.x + bounds.width + 1.0
                        && gy >= bounds.y - 1.0
                        && gy <= bounds.y + bounds.height + 1.0
                });
                if overlaps {
                    glyph_colors.push(color);
                }
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Icon { bounds: local, .. },
                color,
                ..
            } if rects_overlap(world.bounds(local), bounds, 0.0) => {
                glyph_colors.push(color);
            }
            _ => {}
        }
    }
    NodePaintSignature {
        bg: style.background,
        border: style.border_color,
        opacity: style.opacity,
        fg: ui.tree.node_foreground(target),
        quads,
        glyph_colors,
    }
}

pub(crate) fn drained_action_names(ui: &mut FretTester) -> Vec<(String, Option<String>)> {
    let actions = ui.take_output().actions;
    actions
        .into_iter()
        .filter_map(|action| match action {
            UiAction::Trigger {
                action, payload, ..
            } => {
                let name = ui.store.action_interner().resolve(action)?.to_owned();
                let arg = match payload {
                    Some(UiValue::Str(s)) => Some(s.to_string()),
                    Some(UiValue::I64(v)) => Some(v.to_string()),
                    Some(UiValue::F64(v)) => Some(format!("{v}")),
                    Some(UiValue::Bool(v)) => Some(v.to_string()),
                    _ => None,
                };
                Some((name, arg))
            }
            _ => None,
        })
        .collect()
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
    for _ in 0..64 {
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

/// Checks target-node-scoped paint transitions on hover, frame-1 press, and post-release under
/// real motion, verifies observable action emission on enabled controls, advances hold controls
/// to their real confirmation duration when `hold_confirm_ms` is `Some`, and asserts disabled
/// controls stay visually distinct, emit ZERO actions, and produce ZERO target-scoped paint deltas.
#[track_caller]
pub(crate) fn assert_hover_press_disabled_actions(
    ui: &mut FretTester,
    enabled: NodeId,
    disabled: NodeId,
    expected_action: (&str, Option<&str>),
    hold_confirm_ms: Option<u64>,
    context: &str,
) {
    pointer_leave(ui);
    ui.pump_until_settled().unwrap();
    let _ = ui.take_output();

    let resting_sig = target_paint_signature(ui, enabled);
    let enabled_rest_bg = resting_sig.bg;
    let enabled_rest_border = resting_sig.border;
    let enabled_rest_opacity = resting_sig.opacity;
    let enabled_rest_fg = resting_sig.fg;

    // Hover transition (frame 1 under normal motion + settle).
    hover_node(ui, enabled);
    assert!(
        ui.tree.pseudo_state(enabled).contains(PseudoState::HOVERED),
        "{context}: enabled control did not enter :hover"
    );
    let hover_frame1 = target_paint_signature(ui, enabled);
    ui.pump_until_settled().unwrap();
    let hover_settled = target_paint_signature(ui, enabled);
    assert!(
        hover_frame1 != resting_sig || hover_settled != resting_sig,
        "{context}: hover produced no target-scoped paint delta"
    );

    // Frame-1 immediate press transition (must respond on frame 1 even with normal motion!).
    pointer_down_on(ui, enabled);
    assert!(
        ui.tree.pseudo_state(enabled).contains(PseudoState::ACTIVE),
        "{context}: enabled control did not enter :pressed"
    );
    let pressed_frame1 = target_paint_signature(ui, enabled);
    assert_ne!(
        hover_settled, pressed_frame1,
        "{context}: press produced no frame-1 target-scoped paint delta from hover"
    );

    if let Some(hold_ms) = hold_confirm_ms {
        // Hold action must NOT confirm prematurely on frame 1.
        let early = drained_action_names(ui);
        assert!(
            early.is_empty(),
            "{context}: hold control confirmed prematurely on frame 1: {early:?}"
        );
        let mut elapsed = 16u64;
        while elapsed <= hold_ms + 120 {
            ui.pump(Duration::from_millis(50)).unwrap();
            elapsed += 50;
        }
    }

    pointer_up_on(ui, enabled);
    pointer_leave(ui);
    ui.pump_until_settled().unwrap();

    assert!(
        !ui.tree.pseudo_state(enabled).contains(PseudoState::ACTIVE)
            && !ui.tree.pseudo_state(enabled).contains(PseudoState::HOVERED),
        "{context}: enabled control remained stuck in :pressed or :hover after release"
    );
    let post_release_sig = target_paint_signature(ui, enabled);
    assert_ne!(
        pressed_frame1, post_release_sig,
        "{context}: post-release target-scoped paint remained stuck at :pressed"
    );

    let actions = drained_action_names(ui);
    assert!(
        actions
            .iter()
            .any(|(name, arg)| name == expected_action.0 && arg.as_deref() == expected_action.1),
        "{context}: enabled control did not emit expected action {expected_action:?}; got {actions:?}"
    );

    // Disabled control: distinct visuals, zero :pressed, zero paint delta, ZERO emitted actions.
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
    let disabled_sig_before = target_paint_signature(ui, disabled);
    let distinct = disabled_sig_before.opacity != enabled_rest_opacity
        || disabled_sig_before.bg != enabled_rest_bg
        || disabled_sig_before.border != enabled_rest_border
        || disabled_sig_before.fg != enabled_rest_fg;
    assert!(
        distinct,
        "{context}: disabled control has no distinct visual treatment"
    );

    pointer_down_on(ui, disabled);
    assert!(
        !ui.tree.pseudo_state(disabled).contains(PseudoState::ACTIVE),
        "{context}: disabled control accepted :pressed"
    );
    if let Some(hold_ms) = hold_confirm_ms {
        let mut elapsed = 16u64;
        while elapsed <= hold_ms + 120 {
            ui.pump(Duration::from_millis(50)).unwrap();
            elapsed += 50;
        }
    }
    pointer_up_on(ui, disabled);
    pointer_leave(ui);
    ui.pump_until_settled().unwrap();

    assert_eq!(
        disabled_sig_before,
        target_paint_signature(ui, disabled),
        "{context}: clicking disabled control mutated target-scoped paint"
    );
    let disabled_actions = drained_action_names(ui);
    assert!(
        disabled_actions.is_empty(),
        "{context}: disabled control emitted actions: {disabled_actions:?}"
    );
}

/// Resolves a node's effective accessible name from `label` OR its `labelled_by` target(s).
pub(crate) fn resolve_accessible_name(ui: &FretTester, node: NodeId) -> Option<String> {
    let sem = ui.tree.semantic_node(node)?;
    if let Some(label) = sem
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(label.to_owned());
    }
    let label_node = sem.labelled_by?;
    if let Some(target_sem) = ui.tree.semantic_node(label_node)
        && let Some(label) = target_sem
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(label.to_owned());
    }
    if let Some(text) = ui.tree.text_content(label_node) {
        let trimmed = text.as_str().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    // Check direct painted text descendants of a `labelled_by` container if any.
    for child in ui.tree.children(label_node) {
        if let Some(text) = ui.tree.text_content(*child) {
            let trimmed = text.as_str().trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Targeted interactive owner assertion (`P2-16`): locates one exact interactive owner and
/// verifies its painted visibility, exact `SemanticsRole`, resolved non-empty accessible name
/// (including `labelled_by` resolution), expected name substring (when provided), and required
/// `SemanticsActions`.
#[track_caller]
pub(crate) fn assert_interactive_owner(
    ui: &FretTester,
    node: NodeId,
    expected_role: SemanticsRole,
    expected_name: Option<&str>,
    required_actions: SemanticsActions,
    context: &str,
) -> String {
    assert!(
        ui.tree.is_painted(node),
        "{context}: expected interactive owner {node:?} to be painted"
    );
    let sem = ui
        .tree
        .semantic_node(node)
        .unwrap_or_else(|| panic!("{context}: missing semantic_node on {node:?}"));
    assert_eq!(
        sem.role,
        expected_role,
        "{context}: node {node:?} (key={:?}) had role {:?}, expected {:?}",
        ui.tree.key(node),
        sem.role,
        expected_role
    );
    let resolved_name = resolve_accessible_name(ui, node).unwrap_or_else(|| {
        panic!(
            "{context}: interactive owner {node:?} ({:?}, key={:?}) has no resolved accessible name (label={:?}, labelled_by={:?})",
            sem.role,
            ui.tree.key(node),
            sem.label,
            sem.labelled_by
        )
    });
    if let Some(expected) = expected_name {
        assert!(
            resolved_name.contains(expected),
            "{context}: interactive owner {node:?} resolved name {resolved_name:?} did not contain {expected:?}"
        );
    }
    assert!(
        sem.actions.contains(required_actions),
        "{context}: interactive owner {node:?} ({resolved_name:?}, {:?}) missing required actions {required_actions:?}; actual={:?}",
        sem.role,
        sem.actions
    );
    let bounds = required_bounds(ui, node);
    assert!(
        bounds.width >= 8.0 && bounds.height >= 8.0,
        "{context}: interactive owner {node:?} ({resolved_name:?}) collapsed to {bounds:?}"
    );
    resolved_name
}

/// Asserts that all interactive nodes in the surface (including `SpinButton`, `MultilineTextInput`,
/// `TreeItem`, `Option`, etc.) have resolved non-empty accessible names and non-collapsed geometry.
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
                | SemanticsRole::SpinButton
                | SemanticsRole::Tab
                | SemanticsRole::ComboBox
                | SemanticsRole::TextInput
                | SemanticsRole::MultilineTextInput
                | SemanticsRole::SearchBox
                | SemanticsRole::MenuItem
                | SemanticsRole::MenuItemCheckBox
                | SemanticsRole::MenuItemRadio
                | SemanticsRole::Link
                | SemanticsRole::Option
                | SemanticsRole::TreeItem
        );
        if !is_interactive {
            continue;
        }
        interactive_count += 1;
        let resolved = resolve_accessible_name(ui, node);
        assert!(
            resolved.is_some(),
            "{context}: interactive node {node:?} ({:?}, key={:?}, labelled_by={:?}) has empty resolved accessible name",
            sem.role,
            ui.tree.key(node),
            sem.labelled_by
        );
        let bounds = required_bounds(ui, node);
        assert!(
            bounds.width >= 8.0 && bounds.height >= 8.0,
            "{context}: interactive node {node:?} ({resolved:?}) collapsed to {bounds:?}"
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

pub(crate) fn is_descendant_of(ui: &FretTester, node: NodeId, ancestor: NodeId) -> bool {
    std::iter::successors(Some(node), |&n| ui.tree.parent(n)).any(|n| n == ancestor)
}

pub(crate) fn is_text_painted(ui: &FretTester, caption: &str) -> bool {
    ui.tree.node_ids().any(|id| {
        ui.tree.is_painted(id)
            && !ui.tree.is_exiting_subtree(id)
            && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == caption)
            && ui
                .tree
                .visual_bounds(id)
                .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
    })
}

#[track_caller]
pub(crate) fn assert_text_present(ui: &FretTester, caption: &str, context: &str) {
    assert!(
        is_text_painted(ui, caption),
        "{context}: missing painted text {caption:?}"
    );
}

#[track_caller]
pub(crate) fn assert_text_present_in_subtree(
    ui: &FretTester,
    ancestor: NodeId,
    caption: &str,
    context: &str,
) -> NodeId {
    let found = ui.tree.node_ids().find(|&id| {
        is_descendant_of(ui, id, ancestor)
            && ui.tree.is_painted(id)
            && !ui.tree.is_exiting_subtree(id)
            && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == caption)
            && ui
                .tree
                .visual_bounds(id)
                .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
    });
    found.unwrap_or_else(|| {
        panic!("{context}: missing painted text {caption:?} inside subtree {ancestor:?}")
    })
}

#[track_caller]
pub(crate) fn assert_no_plain_text(ui: &FretTester, forbidden: &[&str], context: &str) {
    for node in ui.tree.node_ids() {
        if !ui.tree.is_painted(node) || ui.tree.is_exiting_subtree(node) {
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

/// Computes the effective visible clip rect for `target` intersected with the viewport, then
/// asserts `target`'s center is inside that clip rect and hit-testing reaches `target` (or a
/// descendant).
#[track_caller]
pub(crate) fn assert_within_clip_and_hit_testable(
    ui: &FretTester,
    target: NodeId,
    viewport: [u32; 2],
    context: &str,
) -> Rect {
    let bounds = required_bounds(ui, target);
    let mut effective_clip = Rect::new(0.0, 0.0, viewport[0] as f32, viewport[1] as f32);
    let list = ui.draw_list();
    let mut clip_stack = vec![effective_clip];
    for (cmd, world) in paint_commands(ui) {
        match *cmd {
            DrawCmd::PushClip(shape) => {
                let rect = list
                    .resolve_clip(shape, PixelSnap::new(ui.scale_factor(), world))
                    .unwrap()
                    .coarse_bounds(world);
                let next = clip_stack
                    .last()
                    .copied()
                    .unwrap()
                    .intersection(rect)
                    .unwrap_or_default();
                clip_stack.push(next);
            }
            DrawCmd::PopClip => {
                clip_stack.pop();
            }
            DrawCmd::SdfQuad { bounds: local, .. } => {
                let world_rect = world.bounds(local);
                if (world_rect.x - bounds.x).abs() <= 1.5
                    && (world_rect.y - bounds.y).abs() <= 1.5
                    && (world_rect.width - bounds.width).abs() <= 1.5
                    && (world_rect.height - bounds.height).abs() <= 1.5
                    && let Some(&clip) = clip_stack.last()
                {
                    effective_clip = clip;
                }
            }
            _ => {}
        }
    }
    let visible = bounds.intersection(effective_clip).unwrap_or_default();
    assert!(
        visible.width >= bounds.width.min(12.0) * 0.5
            && visible.height >= bounds.height.min(12.0) * 0.5,
        "{context}: target {target:?} bounds {bounds:?} clipped outside effective clip {effective_clip:?} (visible={visible:?})"
    );
    let center = [
        visible.x + visible.width / 2.0,
        visible.y + visible.height / 2.0,
    ];
    let hit = ui.tree.hit_test(ui.root(), center).unwrap_or_else(|| {
        panic!("{context}: hit_test returned None at {center:?} for target {target:?} ({bounds:?})")
    });
    assert!(
        is_descendant_of(ui, hit, target) || is_descendant_of(ui, target, hit),
        "{context}: hit_test at {center:?} hit {hit:?} (key={:?}) instead of target {target:?} (key={:?})",
        ui.tree.key(hit),
        ui.tree.key(target)
    );
    visible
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

/// Enforces clean layout AND zero `TextTruncation` anomalies on labels expected to display in full.
#[track_caller]
pub(crate) fn assert_clean_at(ui: &mut FretTester, viewport: [u32; 2], scale: f32, context: &str) {
    assert_layout_with_truncation_allowlist(ui, viewport, scale, context, &[]);
}
