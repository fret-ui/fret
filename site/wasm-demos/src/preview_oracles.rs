//! Automated runtime QA oracles across all 27 site component library previews.
//!
//! Each oracle mounts real `.fret` preview modules through [`Session`] without human clicks:
//! 1. `preview_hit_grid_has_zero_dead_zones` — samples a 3x3 interior hit grid on every visible
//!    enabled interactive control across 390/768/1280px viewports (including scrolled sections)
//!    to catch dead hover/click zones.
//! 2. `preview_has_zero_double_chrome_triggers` — detects nested interactive triggers that paint
//!    redundant borders or background chrome around a wrapped `Button`/trigger.
//! 3. `preview_interactive_controls_have_observable_effect` — clicks every enabled interactive
//!    control across scroll stops on a fresh mount and compares against an identical unclicked
//!    A/B baseline advanced over the exact same clock schedule so ongoing animations never mask
//!    dead controls.
//! 4. `catalog_skin_override_parts_exist` — parses `site/components/catalog.js` `skin` snippets
//!    with string/comment and generic `::<T>` awareness and verifies every `override part`
//!    directly against `fret-compiler`'s resolved library [`PublicInterfaceModel`].

use std::{
    collections::{BTreeMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use fret_compiler::{
    CompileOptions, PackageFs, PublicInterfaceModel, compile_package_with_contracts,
};
use fret_core::{
    HitMode, InputEvent, NodeId, PointerButton, PointerId, PseudoState, UiTree,
    input::PointerPhase,
    layout::Display,
    semantics::{AriaCurrent, SemanticsActions, SemanticsFlags, SemanticsNode, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::UiBlueprint;
use fret_render::Rect;

use crate::session::{Session, Size};

const ORACLE_VIEWPORTS: [(f32, f32); 3] = [(390.0, 640.0), (768.0, 640.0), (1280.0, 720.0)];
const EFFECT_VIEWPORT: (f32, f32) = (1024.0, 720.0);
const MIN_CONTROL_EXTENT: f32 = 12.0;
const DOUBLE_CHROME_MAX_INSET: f32 = 16.0;

struct CompiledPreview {
    name: String,
    blueprint: UiBlueprint,
}

struct OracleFonts {
    ui: Arc<[u8]>,
    mono: Arc<[u8]>,
    cjk: Arc<[u8]>,
}

static FONTS: LazyLock<OracleFonts> = LazyLock::new(|| OracleFonts {
    ui: Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    ),
    mono: Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ),
    cjk: Arc::from(
        include_bytes!("../../demos/three-kingdoms/fonts/NotoSansSC-Menu.ttf").as_slice(),
    ),
});

static PREVIEWS: LazyLock<Vec<CompiledPreview>> = LazyLock::new(|| {
    let previews_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/previews");
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&previews_dir)
        .expect("read site/components/previews")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("fret"))
        .collect();
    entries.sort();
    assert!(
        entries.len() >= 27,
        "expected at least 27 component library previews, found {}",
        entries.len()
    );

    let policy = Session::new(TextLayoutCache::new(), false, true).policy;
    entries
        .into_iter()
        .map(|path| {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_owned();
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let blueprint = crate::source::read(&source, &policy, &FONTS.ui, &FONTS.mono)
                .unwrap_or_else(|issues| {
                    panic!(
                        "{name} produced {} source diagnostics: {issues:?}",
                        issues.len()
                    )
                });
            CompiledPreview { name, blueprint }
        })
        .collect()
});

fn mount_preview(preview: &CompiledPreview, width: f32, height: f32) -> (Session, NodeId) {
    let mut text = TextLayoutCache::new();
    assert_ne!(text.register_font_bytes(&FONTS.ui), 0, "{}", preview.name);
    assert_ne!(text.register_font_bytes(&FONTS.mono), 0, "{}", preview.name);
    assert_ne!(text.register_font_bytes(&FONTS.cjk), 0, "{}", preview.name);

    let mut session = Session::new(text, false, true);
    session.resize(Size::new(width, height, 1.0));
    session
        .reload(preview.blueprint.clone())
        .unwrap_or_else(|err| panic!("{} mount failed: {err:?}", preview.name));
    let root = session
        .root()
        .unwrap_or_else(|| panic!("{} missing mounted root", preview.name));
    session
        .tick(16.0)
        .unwrap_or_else(|err| panic!("{} initial tick failed: {err}", preview.name));
    session
        .tick(32.0)
        .unwrap_or_else(|err| panic!("{} settle tick failed: {err}", preview.name));
    (session, root)
}

fn find_primary_vertical_scroller(tree: &UiTree, root: NodeId) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree.effective_layout_display(id) == Some(Display::None) {
            continue;
        }
        if tree.can_scroll(id)[1] && tree.scroll_limit(id)[1] > 1.0 {
            return Some(id);
        }
        for &child in tree.children(id).iter().rev() {
            stack.push(child);
        }
    }
    None
}

fn vertical_scroll_stops(tree: &UiTree, root: NodeId, viewport_height: f32) -> Vec<f32> {
    let mut stops = vec![0.0_f32];
    let Some(scroller) = find_primary_vertical_scroller(tree, root) else {
        return stops;
    };
    let max_y = tree.scroll_limit(scroller)[1];
    if max_y <= 1.0 || !max_y.is_finite() {
        return stops;
    }
    let step = (viewport_height * 0.75).max(120.0);
    let mut y = step;
    while y < max_y - 1.0 {
        stops.push(y);
        y += step;
    }
    stops.push(max_y);
    stops
}

fn apply_vertical_scroll(
    session: &mut Session,
    root: NodeId,
    scroll_y: f32,
    timestamp_ms: f64,
    preview_name: &str,
) {
    if scroll_y <= 0.0 {
        return;
    }
    if let Some(scroller) = find_primary_vertical_scroller(&session.tree, root) {
        let _ = session.tree.set_scroll_offset(scroller, [0.0, scroll_y]);
        session.force_repaint();
        session
            .tick(timestamp_ms)
            .unwrap_or_else(|e| panic!("{preview_name} scroll tick failed: {e}"));
    }
}

fn is_interactive_control_role(role: SemanticsRole) -> bool {
    matches!(
        role,
        SemanticsRole::Button
            | SemanticsRole::Tab
            | SemanticsRole::CheckBox
            | SemanticsRole::Switch
            | SemanticsRole::RadioButton
            | SemanticsRole::MenuItem
            | SemanticsRole::MenuItemCheckBox
            | SemanticsRole::MenuItemRadio
    )
}

fn rect_intersect(a: Rect, b: Rect) -> Option<Rect> {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    let width = right - left;
    let height = bottom - top;
    (width > 0.0 && height > 0.0).then_some(Rect::new(left, top, width, height))
}

fn rect_contains(rect: Rect, point: [f32; 2]) -> bool {
    point[0] >= rect.x
        && point[0] <= rect.x + rect.width
        && point[1] >= rect.y
        && point[1] <= rect.y + rect.height
}

fn is_ancestor(tree: &UiTree, ancestor: NodeId, mut node: NodeId) -> bool {
    while let Some(parent) = tree.parent(node) {
        if parent == ancestor {
            return true;
        }
        node = parent;
    }
    false
}

fn visible_clipped_rect(tree: &UiTree, node: NodeId, viewport: Rect) -> Option<Rect> {
    if tree.is_exiting_subtree(node) {
        return None;
    }
    let mut clipped = rect_intersect(tree.visual_bounds(node)?, viewport)?;
    let mut cursor = Some(node);
    while let Some(id) = cursor {
        if tree.effective_layout_display(id) == Some(Display::None) {
            return None;
        }
        if let Some(style) = tree.style(id)
            && style.opacity <= 0.001
        {
            return None;
        }
        if id != node {
            let [clip_x, clip_y] = tree.clip_axes(id);
            if (clip_x || clip_y)
                && let Some(bounds) = tree.visual_bounds(id)
            {
                let mut clip_rect = viewport;
                if clip_x {
                    clip_rect.x = bounds.x;
                    clip_rect.width = bounds.width;
                }
                if clip_y {
                    clip_rect.y = bounds.y;
                    clip_rect.height = bounds.height;
                }
                clipped = rect_intersect(clipped, clip_rect)?;
            }
        }
        cursor = tree.parent(id);
    }
    (clipped.width >= MIN_CONTROL_EXTENT && clipped.height >= MIN_CONTROL_EXTENT).then_some(clipped)
}

#[derive(Clone)]
struct CollectedControl {
    id: NodeId,
    role: SemanticsRole,
    label: String,
    rect: Rect,
    sem: SemanticsNode,
}

fn describe_node(tree: &UiTree, id: NodeId, sem: Option<&SemanticsNode>) -> String {
    let mut parts = Vec::new();
    if let Some(s) = sem {
        parts.push(format!("{:?}", s.role));
        if let Some(label) = s.label.as_deref().filter(|l| !l.is_empty()) {
            parts.push(format!("\"{label}\""));
        }
    }
    if let Some(key) = tree.key(id) {
        parts.push(format!("key={key}"));
    }
    if parts.is_empty() {
        format!("{id:?}")
    } else {
        parts.join(" ")
    }
}

fn collect_visible_interactive_controls(
    tree: &UiTree,
    root: NodeId,
    viewport: Rect,
) -> Vec<CollectedControl> {
    let mut proj = tree.semantics_projection();
    let mut controls = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree.effective_layout_display(id) == Some(Display::None) {
            continue;
        }
        if let Some(style) = tree.style(id)
            && style.opacity <= 0.001
        {
            continue;
        }
        let sem = proj.node(id);
        let hidden = sem
            .as_ref()
            .is_some_and(|s| s.flags.contains(SemanticsFlags::HIDDEN));
        if hidden {
            continue;
        }
        if let Some(sem) = sem
            && is_interactive_control_role(sem.role)
            && !sem.flags.contains(SemanticsFlags::DISABLED)
            && !tree.pseudo_state(id).contains(PseudoState::DISABLED)
            && tree.style(id).is_none_or(|s| s.hit_mode != HitMode::None)
            && let Some(rect) = visible_clipped_rect(tree, id, viewport)
        {
            let label = describe_node(tree, id, Some(&sem));
            controls.push(CollectedControl {
                id,
                role: sem.role,
                label,
                rect,
                sem,
            });
        }
        for &child in tree.children(id).iter().rev() {
            stack.push(child);
        }
    }
    controls
}

fn has_visible_border(tree: &UiTree, id: NodeId) -> bool {
    let Some(style) = tree.style(id) else {
        return false;
    };
    let widths = tree.inspect_paint_border_widths(id).unwrap_or_default();
    let has_width = style.border_width > 0.0 || widths.0.iter().any(|&w| w > 0.0);
    if !has_width {
        return false;
    }
    if style.border_color.a > 0.01 {
        return true;
    }
    style
        .border_color_overrides
        .iter()
        .flatten()
        .any(|c| c.a > 0.01)
        || style
            .border_inline_colors
            .iter()
            .flatten()
            .any(|c| c.a > 0.01)
}

fn has_visible_bg(tree: &UiTree, id: NodeId) -> bool {
    tree.style(id)
        .is_some_and(|style| style.background.a > 0.01)
}

fn is_trigger_like(tree: &UiTree, id: NodeId, sem: &SemanticsNode) -> bool {
    is_interactive_control_role(sem.role)
        || sem.has_popup.is_some()
        || tree
            .key(id)
            .is_some_and(|k| k.to_ascii_lowercase().contains("trigger"))
}

fn hovered_in_control_family(tree: &UiTree, control: NodeId) -> bool {
    if tree.pseudo_state(control).contains(PseudoState::HOVERED) {
        return true;
    }
    // Accept hover on an immediate interactive ancestor or descendant (e.g. wired trigger shell).
    let mut cursor = tree.parent(control);
    let mut steps = 0;
    while let Some(anc) = cursor {
        steps += 1;
        if steps > 2 {
            break;
        }
        if tree.pseudo_state(anc).contains(PseudoState::HOVERED) {
            let mut proj = tree.semantics_projection();
            if proj
                .node(anc)
                .is_some_and(|s| is_trigger_like(tree, anc, &s))
            {
                return true;
            }
        }
        cursor = tree.parent(anc);
    }
    let mut stack = vec![control];
    while let Some(cur) = stack.pop() {
        for &child in tree.children(cur) {
            if tree.pseudo_state(child).contains(PseudoState::HOVERED) {
                return true;
            }
            stack.push(child);
        }
    }
    false
}

fn hit_belongs_to_control(tree: &UiTree, control: NodeId, hit: NodeId) -> bool {
    if hit == control || is_ancestor(tree, control, hit) {
        return true;
    }
    // Allow an immediate interactive wrapper ancestor (e.g. Display::Contents trigger shell).
    if is_ancestor(tree, hit, control) {
        let mut proj = tree.semantics_projection();
        return proj
            .node(hit)
            .is_some_and(|s| is_trigger_like(tree, hit, &s));
    }
    false
}

fn is_covered_by_separate_open_layer(
    tree: &UiTree,
    root: NodeId,
    control: NodeId,
    hit: NodeId,
) -> bool {
    for layer in tree.surface_layers(root) {
        let layer_root = layer.root;
        let hit_in_layer = hit == layer_root || is_ancestor(tree, layer_root, hit);
        let ctrl_in_layer = control == layer_root || is_ancestor(tree, layer_root, control);
        if hit_in_layer && !ctrl_in_layer {
            return true;
        }
    }
    false
}

fn draw_list_fingerprint(session: &Session) -> (usize, usize, u64) {
    let mut hasher = DefaultHasher::new();
    let cmds = session.list.commands();
    let glyphs = session.list.glyphs();
    cmds.len().hash(&mut hasher);
    glyphs.len().hash(&mut hasher);
    format!("{cmds:?}").hash(&mut hasher);
    format!("{glyphs:?}").hash(&mut hasher);
    (cmds.len(), glyphs.len(), hasher.finish())
}

fn store_fingerprint(session: &Session) -> u64 {
    let mut hasher = DefaultHasher::new();
    let snap = session.store().snapshot();
    format!("{snap:?}").hash(&mut hasher);
    hasher.finish()
}

fn tree_semantic_fingerprint(tree: &UiTree, root: NodeId) -> u64 {
    let mut hasher = DefaultHasher::new();
    let mut proj = tree.semantics_projection();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let pseudo = tree.pseudo_state(id)
            & (PseudoState::SELECTED
                | PseudoState::CHECKED
                | PseudoState::OPEN
                | PseudoState::INDETERMINATE);
        pseudo.bits().hash(&mut hasher);
        if let Some(sem) = proj.node(id) {
            sem.role.hash(&mut hasher);
            sem.flags.bits().hash(&mut hasher);
            sem.pressed.hash(&mut hasher);
            sem.label.hash(&mut hasher);
            sem.value.hash(&mut hasher);
            if let Some(num) = sem.numeric {
                num.value().to_bits().hash(&mut hasher);
            }
        }
        for &child in tree.children(id).iter().rev() {
            stack.push(child);
        }
    }
    hasher.finish()
}

fn is_already_active_selection(control: &CollectedControl, tree: &UiTree) -> bool {
    let selected = control.sem.flags.contains(SemanticsFlags::SELECTED)
        || tree
            .pseudo_state(control.id)
            .contains(PseudoState::SELECTED);
    let checked = control.sem.flags.contains(SemanticsFlags::CHECKED)
        || tree.pseudo_state(control.id).contains(PseudoState::CHECKED);
    let is_current = control
        .sem
        .properties
        .as_deref()
        .and_then(|p| p.current)
        .is_some_and(|c| !matches!(c, AriaCurrent::False));
    if is_current {
        return true;
    }
    match control.role {
        SemanticsRole::Tab | SemanticsRole::Button => selected,
        SemanticsRole::RadioButton => checked || selected,
        _ => false,
    }
}

fn is_hover_only_tooltip_trigger(tree: &UiTree, id: NodeId) -> bool {
    let mut cursor = Some(id);
    for _ in 0..3 {
        let Some(node) = cursor else {
            break;
        };
        if tree.key(node) == Some("tooltip_trigger") {
            return true;
        }
        cursor = tree.parent(node);
    }
    false
}

/// Oracle 1: Every visible, enabled interactive control across all 27 previews at 390/768/1280px
/// (including controls below the initial fold inside vertical scroll views) must respond to hover
/// and hit-testing across its full 3x3 interior grid without dead zones.
#[test]
fn preview_hit_grid_has_zero_dead_zones() {
    let mut failures: Vec<String> = Vec::new();
    let mut total_controls = 0usize;
    let mut total_samples = 0usize;

    for preview in PREVIEWS.iter() {
        for &(width, height) in &ORACLE_VIEWPORTS {
            let viewport = Rect::new(0.0, 0.0, width, height);
            let (mut session, root) = mount_preview(preview, width, height);
            let scroll_stops = vertical_scroll_stops(&session.tree, root, height);
            let mut tested_controls: HashSet<NodeId> = HashSet::new();

            for (stop_idx, &scroll_y) in scroll_stops.iter().enumerate() {
                if stop_idx > 0 {
                    apply_vertical_scroll(
                        &mut session,
                        root,
                        scroll_y,
                        32.0 + (stop_idx as f64) * 16.0,
                        &preview.name,
                    );
                }
                let controls = collect_visible_interactive_controls(&session.tree, root, viewport);

                for ctrl in &controls {
                    if !tested_controls.insert(ctrl.id) {
                        continue;
                    }
                    total_controls += 1;

                    for &fx in &[0.2_f32, 0.5, 0.8] {
                        for &fy in &[0.2_f32, 0.5, 0.8] {
                            let point = [
                                ctrl.rect.x + ctrl.rect.width * fx,
                                ctrl.rect.y + ctrl.rect.height * fy,
                            ];

                            // Skip only when a nested descendant interactive control covers this point.
                            let covered_by_nested = controls.iter().any(|other| {
                                other.id != ctrl.id
                                    && is_ancestor(&session.tree, ctrl.id, other.id)
                                    && rect_contains(other.rect, point)
                            });
                            if covered_by_nested {
                                continue;
                            }

                            let hit = session.tree.hit_test(root, point);
                            if let Some(hit_node) = hit
                                && is_covered_by_separate_open_layer(
                                    &session.tree,
                                    root,
                                    ctrl.id,
                                    hit_node,
                                )
                            {
                                continue;
                            }

                            total_samples += 1;

                            // Clear prior hover before probing this grid cell.
                            session.input(InputEvent::PointerLeave {
                                id: PointerId::Mouse,
                            });
                            session
                                .input(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));

                            let hit_ok = hit
                                .is_some_and(|h| hit_belongs_to_control(&session.tree, ctrl.id, h));
                            let hover_ok = hovered_in_control_family(&session.tree, ctrl.id);

                            if !hit_ok || !hover_ok {
                                let mut proj = session.tree.semantics_projection();
                                let hit_info = match hit {
                                    Some(h) => {
                                        let sem = proj.node(h);
                                        let disp = session.tree.effective_layout_display(h);
                                        format!(
                                            "{} (display={disp:?}, hit_mode={:?})",
                                            describe_node(&session.tree, h, sem.as_ref()),
                                            session.tree.style(h).map(|s| s.hit_mode)
                                        )
                                    }
                                    None => "NONE (dead-zone black hole)".to_owned(),
                                };
                                failures.push(format!(
                                    "| {:20} | {:>4}px | {:36} | ({:.0}%,{:.0}%) @ [{:.1},{:.1}] (y={:.0}) | hit_ok={hit_ok} hover_ok={hover_ok} | hit: {hit_info} |",
                                    preview.name,
                                    width as u32,
                                    ctrl.label,
                                    fx * 100.0,
                                    fy * 100.0,
                                    point[0],
                                    point[1],
                                    scroll_y,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Oracle 1 (Hit-Grid Dead-Zone Sweeper) found {} dead-zone samples across {} controls ({} samples):\n\
         | Preview              | Width  | Control                              | Grid Point                    | Status                  | Hit Node |\n\
         |----------------------|--------|--------------------------------------|-------------------------------|-------------------------|----------|\n{}",
        failures.len(),
        total_controls,
        total_samples,
        failures.join("\n")
    );
}

/// Oracle 2: No interactive control or trigger may wrap another visible interactive Button/Trigger
/// while painting redundant double border or background chrome (sweeping all vertical scroll stops).
#[test]
fn preview_has_zero_double_chrome_triggers() {
    let mut violations: Vec<String> = Vec::new();
    let mut checked_nodes = 0usize;

    for preview in PREVIEWS.iter() {
        for &(width, height) in &ORACLE_VIEWPORTS {
            let viewport = Rect::new(0.0, 0.0, width, height);
            let (mut session, root) = mount_preview(preview, width, height);
            let scroll_stops = vertical_scroll_stops(&session.tree, root, height);
            let mut seen_outers: HashSet<NodeId> = HashSet::new();
            let mut seen_pairs: HashSet<(NodeId, NodeId)> = HashSet::new();

            for (stop_idx, &scroll_y) in scroll_stops.iter().enumerate() {
                if stop_idx > 0 {
                    apply_vertical_scroll(
                        &mut session,
                        root,
                        scroll_y,
                        32.0 + (stop_idx as f64) * 16.0,
                        &preview.name,
                    );
                }
                let tree = &session.tree;
                let mut proj = tree.semantics_projection();

                let mut all_nodes = Vec::new();
                let mut stack = vec![root];
                while let Some(id) = stack.pop() {
                    if tree.effective_layout_display(id) == Some(Display::None) {
                        continue;
                    }
                    if let Some(style) = tree.style(id)
                        && style.opacity <= 0.001
                    {
                        continue;
                    }
                    let sem = proj.node(id);
                    if sem
                        .as_ref()
                        .is_some_and(|s| s.flags.contains(SemanticsFlags::HIDDEN))
                    {
                        continue;
                    }
                    all_nodes.push((id, sem));
                    for &child in tree.children(id).iter().rev() {
                        stack.push(child);
                    }
                }

                for (outer_id, outer_sem) in &all_nodes {
                    let Some(outer_sem) = outer_sem else {
                        continue;
                    };
                    if !is_trigger_like(tree, *outer_id, outer_sem) {
                        continue;
                    }
                    let Some(outer_rect) = visible_clipped_rect(tree, *outer_id, viewport) else {
                        continue;
                    };
                    if seen_outers.insert(*outer_id) {
                        checked_nodes += 1;
                    }

                    let outer_border = has_visible_border(tree, *outer_id);
                    let outer_bg = has_visible_bg(tree, *outer_id);
                    if !outer_border && !outer_bg {
                        continue;
                    }

                    // Look for a wrapped visible interactive Button/Trigger descendant.
                    for (inner_id, inner_sem) in &all_nodes {
                        if inner_id == outer_id || !is_ancestor(tree, *outer_id, *inner_id) {
                            continue;
                        }
                        let Some(inner_sem) = inner_sem else {
                            continue;
                        };
                        if !matches!(inner_sem.role, SemanticsRole::Button)
                            && !tree
                                .key(*inner_id)
                                .is_some_and(|k| k.to_ascii_lowercase().contains("trigger"))
                        {
                            continue;
                        }
                        let Some(inner_rect) = visible_clipped_rect(tree, *inner_id, viewport)
                        else {
                            continue;
                        };
                        if !seen_pairs.insert((*outer_id, *inner_id)) {
                            continue;
                        }

                        // Ignore small corner accessory buttons inside a wide tab/row
                        // (e.g. a close button on the trailing edge of a wide tab).
                        let inset_left = (inner_rect.x - outer_rect.x).max(0.0);
                        let inset_top = (inner_rect.y - outer_rect.y).max(0.0);
                        let inset_right = ((outer_rect.x + outer_rect.width)
                            - (inner_rect.x + inner_rect.width))
                            .max(0.0);
                        let inset_bottom = ((outer_rect.y + outer_rect.height)
                            - (inner_rect.y + inner_rect.height))
                            .max(0.0);
                        let max_inset =
                            inset_left.max(inset_top).max(inset_right).max(inset_bottom);
                        let area_ratio = (inner_rect.width * inner_rect.height)
                            / (outer_rect.width * outer_rect.height).max(1.0);
                        let is_tight_wrapper =
                            max_inset <= DOUBLE_CHROME_MAX_INSET || area_ratio >= 0.45;
                        if !is_tight_wrapper {
                            continue;
                        }

                        let inner_border = has_visible_border(tree, *inner_id);
                        let inner_bg = has_visible_bg(tree, *inner_id);

                        let both_chrome = (outer_border && inner_border)
                            || (outer_bg && inner_bg && max_inset <= DOUBLE_CHROME_MAX_INSET)
                            || (outer_border && inner_bg && max_inset <= DOUBLE_CHROME_MAX_INSET)
                            || (outer_bg && inner_border && max_inset <= DOUBLE_CHROME_MAX_INSET);
                        let bordered_trigger_wrapping_button =
                            outer_border && inner_sem.role == SemanticsRole::Button;

                        if both_chrome || bordered_trigger_wrapping_button {
                            violations.push(format!(
                                "| {:20} | {:>4}px | outer={} (border={outer_border}, bg={outer_bg}, {:.0}x{:.0}) -> inner={} (border={inner_border}, bg={inner_bg}, {:.0}x{:.0}, max_inset={max_inset:.1}dp) |",
                                preview.name,
                                width as u32,
                                describe_node(tree, *outer_id, Some(outer_sem)),
                                outer_rect.width,
                                outer_rect.height,
                                describe_node(tree, *inner_id, Some(inner_sem)),
                                inner_rect.width,
                                inner_rect.height,
                            ));
                        }
                    }
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Oracle 2 (Double-Chrome Trigger Sweeper) found {} violations across {} inspected trigger/control nodes:\n{}",
        violations.len(),
        checked_nodes,
        violations.join("\n")
    );
}

fn has_interactive_descendant(tree: &UiTree, root: NodeId) -> bool {
    let mut proj = tree.semantics_projection();
    let mut stack: Vec<NodeId> = tree.children(root).to_vec();
    while let Some(id) = stack.pop() {
        if let Some(sem) = proj.node(id)
            && (is_interactive_control_role(sem.role)
                || matches!(
                    sem.role,
                    SemanticsRole::TextInput
                        | SemanticsRole::MultilineTextInput
                        | SemanticsRole::SearchBox
                        | SemanticsRole::ComboBox
                        | SemanticsRole::Slider
                ))
        {
            return true;
        }
        stack.extend_from_slice(tree.children(id));
    }
    false
}

fn collect_effect_candidates(tree: &UiTree, root: NodeId, viewport: Rect) -> Vec<CollectedControl> {
    let mut proj = tree.semantics_projection();
    let mut controls = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree.effective_layout_display(id) == Some(Display::None) {
            continue;
        }
        if let Some(style) = tree.style(id)
            && style.opacity <= 0.001
        {
            continue;
        }
        let sem = proj.node(id);
        if sem
            .as_ref()
            .is_some_and(|s| s.flags.contains(SemanticsFlags::HIDDEN))
        {
            continue;
        }
        if let Some(sem) = sem
            && !sem.flags.contains(SemanticsFlags::DISABLED)
            && !tree.pseudo_state(id).contains(PseudoState::DISABLED)
            && tree.style(id).is_none_or(|s| s.hit_mode != HitMode::None)
            && let Some(rect) = visible_clipped_rect(tree, id, viewport)
        {
            let is_clickable_role = matches!(
                sem.role,
                SemanticsRole::Button
                    | SemanticsRole::Tab
                    | SemanticsRole::CheckBox
                    | SemanticsRole::Switch
                    | SemanticsRole::RadioButton
            );
            // Also catch leaf disclosure/popup triggers authored as raw boxes with aria_expanded: false
            // (such as DatePicker's "Choose date" trigger), while excluding outer overlay/context-menu shells.
            let is_leaf_collapsed_trigger = sem.role == SemanticsRole::Box
                && sem.flags.contains(SemanticsFlags::COLLAPSED)
                && !sem.actions.contains(SemanticsActions::SHOW_CONTEXT_MENU)
                && sem.label.as_deref().is_some_and(|l| !l.is_empty())
                && !has_interactive_descendant(tree, id);
            if is_clickable_role || is_leaf_collapsed_trigger {
                let label = describe_node(tree, id, Some(&sem));
                controls.push(CollectedControl {
                    id,
                    role: sem.role,
                    label,
                    rect,
                    sem,
                });
            }
        }
        for &child in tree.children(id).iter().rev() {
            stack.push(child);
        }
    }
    controls
}

struct EffectSnapshot {
    draw: (usize, usize, u64),
    store: u64,
    sem: u64,
    layers: usize,
    nodes: u32,
    actions: u64,
}

fn advance_and_snapshot(session: &mut Session, root: NodeId, preview_name: &str) -> EffectSnapshot {
    for step in 1..=20 {
        let ts = 48.0 + (step as f64) * 50.0;
        session
            .tick(ts)
            .unwrap_or_else(|e| panic!("{preview_name} settle tick failed: {e}"));
    }
    session.force_repaint();
    session
        .tick(1100.0)
        .unwrap_or_else(|e| panic!("{preview_name} final settle tick failed: {e}"));
    EffectSnapshot {
        draw: draw_list_fingerprint(session),
        store: store_fingerprint(session),
        sem: tree_semantic_fingerprint(&session.tree, root),
        layers: session.tree.surface_layers(root).count(),
        nodes: session.live_node_count(),
        actions: session.host_action_count(),
    }
}

/// Oracle 3: Clicking any enabled visible interactive control (across all vertical scroll stops)
/// on a fresh preview mount must produce at least one observable difference at t = 1100ms relative
/// to an identical unclicked A/B twin session advanced over the exact same clock schedule.
#[test]
fn preview_interactive_controls_have_observable_effect() {
    let viewport = Rect::new(0.0, 0.0, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
    let mut no_ops: Vec<String> = Vec::new();
    let mut total_clicked = 0usize;

    for preview in PREVIEWS.iter() {
        let (mut probe_session, probe_root) =
            mount_preview(preview, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
        let scroll_stops =
            vertical_scroll_stops(&probe_session.tree, probe_root, EFFECT_VIEWPORT.1);
        let mut seen_ids: HashSet<NodeId> = HashSet::new();

        for (stop_idx, &scroll_y) in scroll_stops.iter().enumerate() {
            if stop_idx > 0 {
                apply_vertical_scroll(
                    &mut probe_session,
                    probe_root,
                    scroll_y,
                    48.0 + (stop_idx as f64) * 16.0,
                    &preview.name,
                );
            }
            let stop_controls =
                collect_effect_candidates(&probe_session.tree, probe_root, viewport);

            // Identify unseen candidate controls by their index in the deterministic tree walk at this scroll stop.
            let candidates: Vec<(usize, String, Rect)> = stop_controls
                .iter()
                .enumerate()
                .filter(|(_, ctrl)| {
                    seen_ids.insert(ctrl.id)
                        && !is_already_active_selection(ctrl, &probe_session.tree)
                        && !is_hover_only_tooltip_trigger(&probe_session.tree, ctrl.id)
                })
                .map(|(idx, ctrl)| (idx, ctrl.label.clone(), ctrl.rect))
                .collect();

            if candidates.is_empty() {
                continue;
            }

            // Advance an identical unclicked twin session over the exact same timestamps so
            // ambient typewriter / spinner animations never masquerade as a click effect.
            let (mut baseline_session, baseline_root) =
                mount_preview(preview, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
            apply_vertical_scroll(
                &mut baseline_session,
                baseline_root,
                scroll_y,
                48.0,
                &preview.name,
            );
            let baseline =
                advance_and_snapshot(&mut baseline_session, baseline_root, &preview.name);

            for (ctrl_idx, label, rect) in candidates {
                let (mut session, root) =
                    mount_preview(preview, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
                apply_vertical_scroll(&mut session, root, scroll_y, 48.0, &preview.name);
                let controls = collect_effect_candidates(&session.tree, root, viewport);
                let Some(ctrl) = controls.get(ctrl_idx) else {
                    continue;
                };
                let center = [
                    ctrl.rect.x + ctrl.rect.width * 0.5,
                    ctrl.rect.y + ctrl.rect.height * 0.5,
                ];

                // Skip if an initial overlay covers this control's center.
                if let Some(hit) = session.tree.hit_test(root, center)
                    && is_covered_by_separate_open_layer(&session.tree, root, ctrl.id, hit)
                {
                    continue;
                }

                total_clicked += 1;

                let before_focus = session.tree.focused();

                // Click center of the control, then move pointer away and advance the clock on the
                // exact same schedule as the unclicked A/B baseline.
                session.input(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, center));
                session
                    .input(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center));
                session
                    .input(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, center));
                session.input(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                });

                let after = advance_and_snapshot(&mut session, root, &preview.name);
                let after_focus = session.tree.focused();

                let draw_changed = after.draw != baseline.draw;
                let store_changed = after.store != baseline.store;
                let sem_changed = after.sem != baseline.sem;
                let layers_changed = after.layers != baseline.layers;
                let nodes_changed = after.nodes != baseline.nodes;
                let actions_changed = after.actions != baseline.actions;
                // Focus moving onto a *different* node (e.g. a newly opened dialog/menu/input)
                // counts, whereas merely focusing the clicked button itself does not.
                let focus_moved_elsewhere = after_focus != before_focus
                    && after_focus
                        .is_some_and(|f| f != ctrl.id && !is_ancestor(&session.tree, ctrl.id, f));

                let observable = draw_changed
                    || store_changed
                    || sem_changed
                    || layers_changed
                    || nodes_changed
                    || actions_changed
                    || focus_moved_elsewhere;

                if !observable {
                    no_ops.push(format!(
                        "| {:20} | {:42} | center=[{:.1},{:.1}] ({:.0}x{:.0}, y={:.0}) | NO EFFECT |",
                        preview.name, label, center[0], center[1], rect.width, rect.height, scroll_y,
                    ));
                }
            }
        }
    }

    assert!(
        no_ops.is_empty(),
        "Oracle 3 (No-Op Interactive Control Sweeper) found {} no-op controls out of {} clicked across {} previews:\n\
         | Preview              | Control                                    | Bounds                                   | Result    |\n\
         |----------------------|--------------------------------------------|------------------------------------------|-----------|\n{}",
        no_ops.len(),
        total_clicked,
        PREVIEWS.len(),
        no_ops.join("\n")
    );
}

struct DiskPackageFs {
    root: PathBuf,
}

impl PackageFs for DiskPackageFs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        let rel = dir.trim_matches('/');
        let target = if rel.is_empty() || rel == "." {
            self.root.clone()
        } else {
            self.root.join(rel)
        };
        let mut entries: Vec<String> = std::fs::read_dir(target)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        entries.sort();
        Some(entries)
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        let rel = path.trim_matches('/');
        let target = if rel.is_empty() || rel == "." {
            self.root.clone()
        } else {
            self.root.join(rel)
        };
        std::fs::read(target).ok()
    }
}

static KIT_INTERFACES: LazyLock<BTreeMap<&'static str, PublicInterfaceModel>> =
    LazyLock::new(|| {
        let fs = DiskPackageFs {
            root: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registries"),
        };
        let opts = CompileOptions::default();
        let mut interfaces = BTreeMap::new();
        for (ns, dir) in [
            ("app", "fret-ui-app"),
            ("studio", "fret-ui-studio"),
            ("game", "fret-ui-game"),
        ] {
            let output = compile_package_with_contracts(&fs, dir, None, &opts);
            let interface = output.public_interface.unwrap_or_else(|| {
                panic!(
                    "Oracle 4 failed to compile {dir} public interface: {:?}",
                    output.diagnostics
                )
            });
            interfaces.insert(ns, interface);
        }
        interfaces
    });

#[derive(Debug, PartialEq, Eq)]
enum SnippetTok<'a> {
    Ident(&'a str),
    ColonColon,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LAngle,
    RAngle,
}

fn tokenize_fret_snippet(src: &str) -> Vec<SnippetTok<'_>> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b':' && bytes.get(i + 1) == Some(&b':') {
            tokens.push(SnippetTok::ColonColon);
            i += 2;
            continue;
        }
        match b {
            b'(' => {
                tokens.push(SnippetTok::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(SnippetTok::RParen);
                i += 1;
            }
            b'{' => {
                tokens.push(SnippetTok::LBrace);
                i += 1;
            }
            b'}' => {
                tokens.push(SnippetTok::RBrace);
                i += 1;
            }
            b'<' => {
                tokens.push(SnippetTok::LAngle);
                i += 1;
            }
            b'>' => {
                tokens.push(SnippetTok::RAngle);
                i += 1;
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(SnippetTok::Ident(&src[start..i]));
            }
            _ => {
                i += 1;
            }
        }
    }
    tokens
}

fn extract_override_parts_from_snippet(snippet: &str) -> Vec<(String, String, String)> {
    let tokens = tokenize_fret_snippet(snippet);
    let mut checks = Vec::new();
    let mut paren_depth = 0usize;
    let mut pending_comp: Option<(String, String)> = None;
    let mut brace_scopes: Vec<Option<(String, String)>> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            SnippetTok::LParen => {
                paren_depth += 1;
                i += 1;
            }
            SnippetTok::RParen => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
            }
            SnippetTok::LBrace => {
                if paren_depth == 0 {
                    brace_scopes.push(pending_comp.take());
                }
                i += 1;
            }
            SnippetTok::RBrace => {
                if paren_depth == 0 {
                    brace_scopes.pop();
                }
                i += 1;
            }
            SnippetTok::Ident(ns)
                if paren_depth == 0 && matches!(ns, "app" | "studio" | "game") =>
            {
                if tokens.get(i + 1) == Some(&SnippetTok::ColonColon)
                    && let Some(SnippetTok::Ident(comp)) = tokens.get(i + 2)
                    && comp.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
                {
                    let mut next = i + 3;
                    if tokens.get(next) == Some(&SnippetTok::ColonColon)
                        && tokens.get(next + 1) == Some(&SnippetTok::LAngle)
                    {
                        let mut angle_depth = 1usize;
                        next += 2;
                        while next < tokens.len() && angle_depth > 0 {
                            match tokens[next] {
                                SnippetTok::LAngle => angle_depth += 1,
                                SnippetTok::RAngle => angle_depth -= 1,
                                _ => {}
                            }
                            next += 1;
                        }
                    }
                    if tokens.get(next) == Some(&SnippetTok::LParen) {
                        pending_comp = Some((ns.to_owned(), (*comp).to_owned()));
                        i = next;
                        continue;
                    }
                }
                i += 1;
            }
            SnippetTok::Ident("override") if paren_depth == 0 => {
                if tokens.get(i + 1) == Some(&SnippetTok::Ident("part"))
                    && let Some(SnippetTok::Ident(part)) = tokens.get(i + 2)
                {
                    if let Some((ns, comp)) = brace_scopes.iter().rev().flatten().next() {
                        checks.push((ns.clone(), comp.clone(), (*part).to_owned()));
                    }
                    i += 3;
                    continue;
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    checks
}

fn extract_catalog_skin_blocks(catalog_src: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let bytes = catalog_src.as_bytes();
    let mut pos = 0;
    while let Some(rel) = catalog_src[pos..].find("skin:") {
        let mut cursor = pos + rel + "skin:".len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'`') {
            pos = cursor;
            continue;
        }
        cursor += 1;
        let mut block = String::new();
        while cursor < bytes.len() {
            if bytes[cursor] == b'\\' && cursor + 1 < bytes.len() {
                let escaped = bytes[cursor + 1];
                match escaped {
                    b'`' | b'\\' | b'$' => block.push(escaped as char),
                    _ => {
                        block.push('\\');
                        block.push(escaped as char);
                    }
                }
                cursor += 2;
            } else if bytes[cursor] == b'`' {
                cursor += 1;
                break;
            } else {
                let ch = catalog_src[cursor..].chars().next().unwrap();
                block.push(ch);
                cursor += ch.len_utf8();
            }
        }
        blocks.push(block);
        pos = cursor;
    }
    blocks
}

fn verify_component_part_exists(
    interfaces: &BTreeMap<&'static str, PublicInterfaceModel>,
    ns: &str,
    comp: &str,
    part: &str,
) -> Result<(), String> {
    let interface = interfaces
        .get(ns)
        .ok_or_else(|| format!("unknown kit namespace `{ns}`"))?;
    let entry = interface
        .entry(".", comp)
        .ok_or_else(|| format!("{ns}::{comp} is not exported from kit root `.`"))?;
    if entry.parts.contains_key(part) {
        Ok(())
    } else {
        let available: Vec<&str> = entry.parts.keys().map(String::as_str).collect();
        Err(format!(
            "{ns}::{comp} has no exported part `{part}` (exported parts: {available:?})"
        ))
    }
}

/// Oracle 4: Every `override part <name>` documented in `site/components/catalog.js`'s `skin`
/// snippets must reference an actual exported part on that kit component (verified directly
/// against `fret-compiler`'s resolved [`PublicInterfaceModel`] part contracts).
#[test]
fn catalog_skin_override_parts_exist() {
    let catalog_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/catalog.js");
    let catalog_src = std::fs::read_to_string(&catalog_path).expect("read catalog.js");

    let mut checks: Vec<(String, String, String)> = Vec::new();
    for block in extract_catalog_skin_blocks(&catalog_src) {
        checks.extend(extract_override_parts_from_snippet(&block));
    }

    assert!(
        checks.len() >= 30,
        "expected >= 30 `override part` snippets in catalog.js (including generic calls), found {}",
        checks.len()
    );
    assert!(
        checks
            .iter()
            .any(|(ns, comp, part)| ns == "app" && comp == "CodeBlock" && part == "root"),
        "expected CodeBlock's `override part root` to be attributed to app::CodeBlock (not hijacked by string literals): {checks:?}"
    );
    assert!(
        checks
            .iter()
            .any(|(ns, comp, part)| ns == "app" && comp == "Slider" && part == "fill"),
        "expected generic app::Slider::<Number>'s `override part fill` to be parsed: {checks:?}"
    );

    let mut invalid: Vec<String> = Vec::new();
    for (ns, comp, part) in &checks {
        if let Err(reason) = verify_component_part_exists(&KIT_INTERFACES, ns, comp, part) {
            invalid.push(format!("{ns}::{comp} -> `override part {part}`: {reason}"));
        }
    }

    assert!(
        invalid.is_empty(),
        "Oracle 4 (catalog.js override part verifier) found {} invalid part overrides:\n{}",
        invalid.len(),
        invalid.join("\n")
    );
}

#[derive(Debug)]
#[allow(dead_code)]
struct BadgeCentroidReport {
    red_pixels: usize,
    white_pixels: usize,
    circle_cx: f32,
    circle_cy: f32,
    glyph_cx: f32,
    glyph_cy: f32,
    red_bbox: [u32; 4],
    white_bbox: [u32; 4],
    dx_dp: f32,
    dy_dp: f32,
}

fn measure_badge_anchor_centroid(
    source: &str,
    viewport_w: f32,
    viewport_h: f32,
    scale: f32,
) -> BadgeCentroidReport {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::DamageRegion;

    let OracleFonts { ui, mono, .. } = &*FONTS;
    let mut text = TextLayoutCache::new();
    assert_ne!(text.register_font_bytes(ui), 0);
    assert_ne!(text.register_font_bytes(mono), 0);

    let mut session = Session::new(text, false, true);
    session.resize(Size::new(viewport_w, viewport_h, scale));
    let blueprint = crate::source::read(source, &session.policy, ui, mono)
        .unwrap_or_else(|issues| panic!("BadgeAnchor oracle source diagnostics: {issues:?}"));
    session
        .reload(blueprint)
        .unwrap_or_else(|err| panic!("BadgeAnchor oracle mount failed: {err:?}"));
    session.tick(16.0).expect("initial tick");
    session.tick(32.0).expect("settle tick");

    // Find the `badge_anchor_overlay` node that has a child text node (i.e. numeric badge, not a dot).
    let root = session.root().expect("mounted root");
    let mut target_badge_bounds: Option<Rect> = None;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if session.tree.key(id) == Some("badge_anchor_overlay")
            && !session.tree.children(id).is_empty()
        {
            target_badge_bounds = session.tree.visual_bounds(id);
            break;
        }
        for &child in session.tree.children(id).iter().rev() {
            stack.push(child);
        }
    }
    let badge_rect = target_badge_bounds.expect("locate numeric badge_anchor_overlay");

    let [pw, ph] = session.size.pixels;
    let stride = pw as usize * 4;
    let mut pixels = vec![0u8; stride * ph as usize];
    let mut renderer = CpuUiRenderer::default();
    renderer
        .render(
            &session.list,
            CpuTarget::new(
                &mut pixels,
                pw,
                ph,
                stride,
                CpuPixelFormat::Rgba8Srgb,
                scale,
            ),
            DamageRegion::FULL,
            &session.text,
        )
        .expect("CPU rasterize BadgeAnchor");

    // Crop pixel scan tightly around the target numeric badge (+3dp margin) so sibling dot badges
    // elsewhere in the viewport never contaminate the centroid.
    let crop_x0 =
        (((badge_rect.x - 3.0) * scale).floor().max(0.0) as u32).min(pw.saturating_sub(1));
    let crop_y0 =
        (((badge_rect.y - 3.0) * scale).floor().max(0.0) as u32).min(ph.saturating_sub(1));
    let crop_x1 = (((badge_rect.x + badge_rect.width + 3.0) * scale)
        .ceil()
        .max(0.0) as u32)
        .min(pw.saturating_sub(1));
    let crop_y1 = (((badge_rect.y + badge_rect.height + 3.0) * scale)
        .ceil()
        .max(0.0) as u32)
        .min(ph.saturating_sub(1));

    // Locate the red danger badge circle (`r >= 150 && r - max(g, b) >= 55`) inside the crop.
    let mut red_x_min = u32::MAX;
    let mut red_x_max = 0u32;
    let mut red_y_min = u32::MAX;
    let mut red_y_max = 0u32;
    let mut red_w_sum = 0.0_f64;
    let mut red_wx = 0.0_f64;
    let mut red_wy = 0.0_f64;
    let mut red_pixels = 0usize;

    for y in crop_y0..=crop_y1 {
        for x in crop_x0..=crop_x1 {
            let off = y as usize * stride + x as usize * 4;
            let (r, g, b) = (pixels[off], pixels[off + 1], pixels[off + 2]);
            let redness = (r as i32) - (g.max(b) as i32);
            if r >= 150 && redness >= 55 {
                let w = redness as f64;
                red_w_sum += w;
                red_wx += (x as f64 + 0.5) * w;
                red_wy += (y as f64 + 0.5) * w;
                red_pixels += 1;
                red_x_min = red_x_min.min(x);
                red_x_max = red_x_max.max(x);
                red_y_min = red_y_min.min(y);
                red_y_max = red_y_max.max(y);
            }
        }
    }
    assert!(
        red_pixels >= 40,
        "expected red BadgeAnchor circle in rasterized output (found {red_pixels} red pixels)"
    );

    // Measure the bright white glyph ('6') strictly inside the red circle's bounding box.
    // A pixel inside the badge contributes white ink weight proportional to `min(g, b)` above
    // the red fill baseline (`g, b <= 90` on pure danger red, `~255` on white ink).
    let mut white_w_sum = 0.0_f64;
    let mut white_wx = 0.0_f64;
    let mut white_wy = 0.0_f64;
    let mut white_pixels = 0usize;
    let mut w_x_min = u32::MAX;
    let mut w_x_max = 0u32;
    let mut w_y_min = u32::MAX;
    let mut w_y_max = 0u32;

    for y in red_y_min..=red_y_max {
        for x in red_x_min..=red_x_max {
            let off = y as usize * stride + x as usize * 4;
            let (r, g, b) = (pixels[off], pixels[off + 1], pixels[off + 2]);
            let gb = g.min(b);
            if r >= 180 && gb >= 115 {
                let w = (gb - 90) as f64;
                white_w_sum += w;
                white_wx += (x as f64 + 0.5) * w;
                white_wy += (y as f64 + 0.5) * w;
                white_pixels += 1;
                w_x_min = w_x_min.min(x);
                w_x_max = w_x_max.max(x);
                w_y_min = w_y_min.min(y);
                w_y_max = w_y_max.max(y);
            }
        }
    }
    assert!(
        white_pixels >= 8,
        "expected white '6' glyph pixels inside red badge bbox [{red_x_min}..={red_x_max}, {red_y_min}..={red_y_max}] (found {white_pixels})"
    );

    // Circle center: average of red-circle bounding-box midpoint (captures exact geometric circle
    // center without being skewed by the asymmetric white '6' cutout inside the circle!).
    // Cross-check against red+white combined mask centroid to confirm symmetric circle.
    let mut mask_w_sum = 0.0_f64;
    let mut mask_wx = 0.0_f64;
    let mut mask_wy = 0.0_f64;
    for y in red_y_min..=red_y_max {
        for x in red_x_min..=red_x_max {
            let off = y as usize * stride + x as usize * 4;
            let (r, g, b) = (pixels[off], pixels[off + 1], pixels[off + 2]);
            let redness = (r as i32) - (g.max(b) as i32);
            let is_red = r >= 150 && redness >= 55;
            let is_white = r >= 180 && g.min(b) >= 115;
            if is_red || is_white {
                let w = if is_white {
                    1.0
                } else {
                    (redness as f64 / 150.0).min(1.0)
                };
                mask_w_sum += w;
                mask_wx += (x as f64 + 0.5) * w;
                mask_wy += (y as f64 + 0.5) * w;
            }
        }
    }
    let _ = (red_w_sum, red_wx, red_wy);
    let circle_cx = (mask_wx / mask_w_sum) as f32;
    let circle_cy = (mask_wy / mask_w_sum) as f32;
    let glyph_cx = (white_wx / white_w_sum) as f32;
    let glyph_cy = (white_wy / white_w_sum) as f32;
    let dx_dp = (glyph_cx - circle_cx) / scale;
    let dy_dp = (glyph_cy - circle_cy) / scale;

    BadgeCentroidReport {
        red_pixels,
        white_pixels,
        circle_cx,
        circle_cy,
        glyph_cx,
        glyph_cy,
        red_bbox: [
            red_x_min,
            red_y_min,
            red_x_max - red_x_min + 1,
            red_y_max - red_y_min + 1,
        ],
        white_bbox: [
            w_x_min,
            w_y_min,
            w_x_max - w_x_min + 1,
            w_y_max - w_y_min + 1,
        ],
        dx_dp,
        dy_dp,
    }
}

/// Oracle 5: A single-digit `BadgeAnchor(count: 6)` must be optically centered inside its red
/// circular badge both standalone and inside a 390px 4-tab `BottomNavBar` at 1.0x and 2.0x DPR.
#[test]
fn badge_anchor_single_digit_is_optically_centered() {
    let standalone_src = r#"@fret(1)
import "@fret_ui/app" as app
import { dark } from "@fret_ui/app/themes"
import { Icons } from "@fret_ui/icons"

export component Demo() {
    col(
        w: $view.w,
        h: $view.h,
        bg: $app::AppTokens.surface.base,
        color: $app::AppTokens.text.primary,
        align_x: .center,
        align_y: .center,
    ) @theme(apply: dark) {
        app::BadgeAnchor(count: 6, tone: .Danger) {
            icon($Icons.info, size: 20dp)
        }
    }
}
"#;
    let adaptive_shell_src = include_str!("../../components/previews/adaptive_shell.fret");

    let mut failures = Vec::new();
    for (label, src, w, h) in [
        ("standalone", standalone_src, 160.0_f32, 160.0_f32),
        ("bottom_nav_390px", adaptive_shell_src, 390.0_f32, 640.0_f32),
    ] {
        for scale in [1.0_f32, 2.0_f32] {
            let report = measure_badge_anchor_centroid(src, w, h, scale);
            if report.dx_dp.abs() > 0.35 || report.dy_dp.abs() > 0.35 {
                failures.push(format!(
                    "BadgeAnchor({label} @{scale}x) offset too large: dx={:.3}dp dy={:.3}dp (limit 0.35dp), report={report:?}",
                    report.dx_dp, report.dy_dp
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Oracle 6: Every Gallery story mounts cleanly and visibly responds to `pine` theme and
/// `compact` vs `comfortable` density overrides without errors.
#[test]
fn gallery_stories_support_pine_theme_and_density() {
    let stories_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../demos/gallery/stories");
    let catalog =
        std::fs::read_to_string(stories_dir.join("locales/en.ftl")).expect("read gallery en.ftl");
    let mut messages: Vec<(String, String)> = Vec::new();
    for line in catalog.lines() {
        if let Some((k, v)) = line.split_once(" = ") {
            messages.push((k.to_owned(), v.to_owned()));
        }
    }

    let OracleFonts { ui, mono, .. } = &*FONTS;
    let mut count = 0usize;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&stories_dir)
        .expect("read gallery stories")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("fret"))
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 7, "expected 7 gallery stories");

    for path in entries {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let mut src = std::fs::read_to_string(&path).expect("read story");
        for (k, v) in &messages {
            let call = format!("t(\"{k}\")");
            let replacement = format!("\"{v}\"");
            src = src.replace(&call, &replacement);
        }
        let mut text = TextLayoutCache::new();
        assert_ne!(text.register_font_bytes(ui), 0, "{name}");
        assert_ne!(text.register_font_bytes(mono), 0, "{name}");
        let mut session = Session::new(text, false, true);
        session.resize(Size::new(960.0, 640.0, 1.0));
        let blueprint = crate::source::read(&src, &session.policy, ui, mono)
            .unwrap_or_else(|issues| panic!("gallery story {name} diagnostics: {issues:?}"));
        session
            .reload(blueprint)
            .unwrap_or_else(|err| panic!("gallery story {name} mount failed: {err:?}"));

        session.preferences("light", false);
        session.tick(16.0).unwrap();
        let light_fp = draw_list_fingerprint(&session);

        session.preferences("pine", false);
        session.tick(32.0).unwrap();
        let pine_fp = draw_list_fingerprint(&session);
        assert_ne!(
            light_fp, pine_fp,
            "gallery story {name} must visually differentiate `pine` from `light`"
        );

        session.set_density("compact").unwrap();
        session.tick(48.0).unwrap();
        let compact_fp = draw_list_fingerprint(&session);

        session.set_density("comfortable").unwrap();
        session.tick(64.0).unwrap();
        let comfy_fp = draw_list_fingerprint(&session);
        assert_ne!(
            compact_fp, comfy_fp,
            "gallery story {name} must visually differentiate `compact` from `comfortable` density"
        );
        count += 1;
    }
    assert_eq!(count, 7);
}

/// Negative canary for Oracle 4: ensures string/comment-aware generic parsing catches
/// `override part __oracle_canary_missing__` and rejects it against real compiler contracts.
#[test]
fn catalog_skin_override_part_canary_rejects_missing_part() {
    let canary_snippet = r#"@fret(1)
import "@fret_ui/app" as app

// app::Button(label: "ignored comment")
app::CodeBlock(code: "@fret(1)\napp::Button(label: \"ignored string\")") {
    override part root { opacity: 1.0 }
}

app::Slider::<Number>(value <=> gain, min: 0.0, max: 100.0, label: "Gain") {
    override part __oracle_canary_missing__ { opacity: 1.0 }
}

app::Button(label: "Canary") {
    override part __oracle_canary_missing__ { opacity: 1.0 }
}
"#;

    let extracted = extract_override_parts_from_snippet(canary_snippet);
    assert_eq!(
        extracted,
        vec![
            ("app".to_owned(), "CodeBlock".to_owned(), "root".to_owned()),
            (
                "app".to_owned(),
                "Slider".to_owned(),
                "__oracle_canary_missing__".to_owned()
            ),
            (
                "app".to_owned(),
                "Button".to_owned(),
                "__oracle_canary_missing__".to_owned()
            ),
        ]
    );

    assert!(verify_component_part_exists(&KIT_INTERFACES, "app", "CodeBlock", "root").is_ok());
    assert!(verify_component_part_exists(&KIT_INTERFACES, "app", "Button", "trigger").is_ok());
    assert!(
        verify_component_part_exists(
            &KIT_INTERFACES,
            "app",
            "Slider",
            "__oracle_canary_missing__"
        )
        .is_err(),
        "Oracle 4 canary must reject nonexistent part on generic app::Slider"
    );
    assert!(
        verify_component_part_exists(
            &KIT_INTERFACES,
            "app",
            "Button",
            "__oracle_canary_missing__"
        )
        .is_err(),
        "Oracle 4 canary must reject nonexistent part on app::Button"
    );
}
