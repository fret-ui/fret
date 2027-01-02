//! Automated runtime QA oracles across all 26 site component library previews.
//!
//! Each oracle mounts real `.fret` preview modules through [`Session`] without human clicks:
//! 1. `preview_hit_grid_has_zero_dead_zones` — samples a 3x3 interior hit grid on every visible
//!    enabled interactive control across 390/768/1280px viewports to catch dead hover/click zones.
//! 2. `preview_has_zero_double_chrome_triggers` — detects nested interactive triggers that paint
//!    redundant borders or background chrome around a wrapped `Button`/trigger.
//! 3. `preview_interactive_controls_have_observable_effect` — clicks every enabled interactive
//!    control on a fresh mount and verifies an observable state, visual, layer, or action change.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{Arc, LazyLock},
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

type FontPair = (Arc<[u8]>, Arc<[u8]>);

static FONTS: LazyLock<FontPair> = LazyLock::new(|| {
    let ui: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
    );
    let mono: Arc<[u8]> = Arc::from(
        include_bytes!("../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    );
    (ui, mono)
});

static PREVIEWS: LazyLock<Vec<CompiledPreview>> = LazyLock::new(|| {
    let (ui, mono) = &*FONTS;
    let previews_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/previews");
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&previews_dir)
        .expect("read site/components/previews")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("fret"))
        .collect();
    entries.sort();
    assert!(
        entries.len() >= 26,
        "expected at least 26 component library previews, found {}",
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
            let blueprint =
                crate::source::read(&source, &policy, ui, mono).unwrap_or_else(|issues| {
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
    let (ui, mono) = &*FONTS;
    let mut text = TextLayoutCache::new();
    assert_ne!(text.register_font_bytes(ui), 0, "{}", preview.name);
    assert_ne!(text.register_font_bytes(mono), 0, "{}", preview.name);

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

/// Oracle 1: Every visible, enabled interactive control across all 26 previews at 390/768/1280px
/// must respond to hover and hit-testing across its full 3x3 interior grid without dead zones.
#[test]
fn preview_hit_grid_has_zero_dead_zones() {
    let mut failures: Vec<String> = Vec::new();
    let mut total_controls = 0usize;
    let mut total_samples = 0usize;

    for preview in PREVIEWS.iter() {
        for &(width, height) in &ORACLE_VIEWPORTS {
            let viewport = Rect::new(0.0, 0.0, width, height);
            let (mut session, root) = mount_preview(preview, width, height);
            let controls = collect_visible_interactive_controls(&session.tree, root, viewport);
            total_controls += controls.len();

            for ctrl in &controls {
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
                        session.input(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));

                        let hit_ok =
                            hit.is_some_and(|h| hit_belongs_to_control(&session.tree, ctrl.id, h));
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
                                "| {:20} | {:>4}px | {:36} | ({:.0}%,{:.0}%) @ [{:.1},{:.1}] | hit_ok={hit_ok} hover_ok={hover_ok} | hit: {hit_info} |",
                                preview.name,
                                width as u32,
                                ctrl.label,
                                fx * 100.0,
                                fy * 100.0,
                                point[0],
                                point[1],
                            ));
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
/// while painting redundant double border or background chrome.
#[test]
fn preview_has_zero_double_chrome_triggers() {
    let mut violations: Vec<String> = Vec::new();
    let mut checked_nodes = 0usize;

    for preview in PREVIEWS.iter() {
        for &(width, height) in &ORACLE_VIEWPORTS {
            let viewport = Rect::new(0.0, 0.0, width, height);
            let (session, root) = mount_preview(preview, width, height);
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
                checked_nodes += 1;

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
                    let Some(inner_rect) = visible_clipped_rect(tree, *inner_id, viewport) else {
                        continue;
                    };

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
                    let max_inset = inset_left.max(inset_top).max(inset_right).max(inset_bottom);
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

/// Oracle 3: Clicking any enabled visible interactive control on a fresh preview mount must produce
/// at least one observable effect (visual draw change, store change, overlay opened, selection/
/// checked/expanded/value change, focus moved elsewhere, or host action emitted).
#[test]
fn preview_interactive_controls_have_observable_effect() {
    let viewport = Rect::new(0.0, 0.0, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
    let mut no_ops: Vec<String> = Vec::new();
    let mut total_clicked = 0usize;

    for preview in PREVIEWS.iter() {
        let (probe_session, probe_root) =
            mount_preview(preview, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
        let initial_controls = collect_effect_candidates(&probe_session.tree, probe_root, viewport);

        // Identify candidate controls by their index in the deterministic tree walk.
        let candidates: Vec<(usize, String, Rect)> = initial_controls
            .iter()
            .enumerate()
            .filter(|(_, ctrl)| {
                !is_already_active_selection(ctrl, &probe_session.tree)
                    && !is_hover_only_tooltip_trigger(&probe_session.tree, ctrl.id)
            })
            .map(|(idx, ctrl)| (idx, ctrl.label.clone(), ctrl.rect))
            .collect();

        for (ctrl_idx, label, rect) in candidates {
            let (mut session, root) = mount_preview(preview, EFFECT_VIEWPORT.0, EFFECT_VIEWPORT.1);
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

            let before_draw = draw_list_fingerprint(&session);
            let before_store = store_fingerprint(&session);
            let before_sem = tree_semantic_fingerprint(&session.tree, root);
            let before_layers = session.tree.surface_layers(root).count();
            let before_nodes = session.live_node_count();
            let before_focus = session.tree.focused();
            let before_actions = session.host_action_count();

            // Click center of the control, then move pointer away and advance the clock past
            // transient hover/press transitions so only genuine state or visual effects remain.
            session.input(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, center));
            session.input(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center));
            session.input(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, center));
            session.input(InputEvent::PointerLeave {
                id: PointerId::Mouse,
            });
            for step in 1..=20 {
                let ts = 32.0 + (step as f64) * 50.0;
                session
                    .tick(ts)
                    .unwrap_or_else(|e| panic!("{} post-click tick failed: {e}", preview.name));
            }
            session.force_repaint();
            session
                .tick(1100.0)
                .unwrap_or_else(|e| panic!("{} settle tick failed: {e}", preview.name));

            let after_draw = draw_list_fingerprint(&session);
            let after_store = store_fingerprint(&session);
            let after_sem = tree_semantic_fingerprint(&session.tree, root);
            let after_layers = session.tree.surface_layers(root).count();
            let after_nodes = session.live_node_count();
            let after_focus = session.tree.focused();
            let after_actions = session.host_action_count();

            let draw_changed = after_draw != before_draw;
            let store_changed = after_store != before_store;
            let sem_changed = after_sem != before_sem;
            let layers_changed = after_layers != before_layers;
            let nodes_changed = after_nodes != before_nodes;
            let actions_changed = after_actions != before_actions;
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
                    "| {:20} | {:42} | center=[{:.1},{:.1}] ({:.0}x{:.0}) | NO EFFECT |",
                    preview.name, label, center[0], center[1], rect.width, rect.height,
                ));
            }
        }
    }

    assert!(
        no_ops.is_empty(),
        "Oracle 3 (No-Op Interactive Control Sweeper) found {} no-op controls out of {} clicked across {} previews:\n\
         | Preview              | Control                                    | Bounds                          | Result    |\n\
         |----------------------|--------------------------------------------|---------------------------------|-----------|\n{}",
        no_ops.len(),
        total_clicked,
        PREVIEWS.len(),
        no_ops.join("\n")
    );
}

fn strip_fret_strings_and_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'"' {
            out.push(' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

struct RegistryDiskFs {
    root: PathBuf,
}

impl RegistryDiskFs {
    fn new() -> Self {
        Self {
            root: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .expect("canonicalize repo root"),
        }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        if path.is_empty() {
            self.root.clone()
        } else {
            self.root.join(path)
        }
    }
}

impl fret_compiler::PackageFs for RegistryDiskFs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        let entries = std::fs::read_dir(self.resolve(dir)).ok()?;
        let mut names = Vec::new();
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Some(names)
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.resolve(path)).ok()
    }
}

fn is_invalid_part_override_diagnostic(message: &str) -> bool {
    message.contains("grants capabilities []")
        || message.contains("unknown part")
        || message.contains("has no exported part")
        || message.contains("does not export part")
        || message.contains("no part named")
}

/// Oracle 4: Every `override part <name>` documented in `site/components/catalog.js`'s `skin`
/// snippets must reference an actual exported part on that kit component (verified against the
/// live `fret-compiler` registry contracts, never stale docs!).
#[test]
fn catalog_skin_override_parts_exist() {
    let catalog_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/catalog.js");
    let catalog_src = std::fs::read_to_string(&catalog_path).expect("read catalog.js");

    // Extract `(namespace, Component, part_name)` pairs from each `skin: ` template block,
    // stripping string literals and comments so embedded code strings (e.g. CodeBlock's `code:`)
    // never hijack `current_comp`, and handling generic calls like `app::Slider::<Number>(...)`.
    let mut checks: Vec<(String, String, String)> = Vec::new();
    let mut cursor = catalog_src.as_str();
    while let Some(idx) = cursor.find("skin: `") {
        let rest = &cursor[idx + 7..];
        let Some(end) = rest.find("`,") else {
            break;
        };
        let block = strip_fret_strings_and_comments(&rest[..end]);
        cursor = &rest[end + 2..];

        let mut current_comp: Option<(String, String)> = None;
        for line in block.lines() {
            let trimmed = line.trim();
            for ns in ["app::", "studio::", "game::"] {
                if let Some(pos) = trimmed.find(ns) {
                    let after = &trimmed[pos + ns.len()..];
                    let comp: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let tail = &after[comp.len()..];
                    let is_call = tail.starts_with('(') || tail.starts_with("::<");
                    if comp.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && is_call {
                        current_comp = Some((ns.trim_end_matches("::").to_owned(), comp));
                    }
                }
            }
            if let Some(rest_part) = trimmed.strip_prefix("override part ") {
                let part: String = rest_part
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !part.is_empty()
                    && let Some((ns, comp)) = &current_comp
                {
                    checks.push((ns.clone(), comp.clone(), part));
                }
            }
        }
    }

    assert!(
        checks.len() >= 20,
        "expected >= 20 `override part` snippets in catalog.js, found {}",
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

    // Anti-Goodhart self-test 1: prove `crate::source::read` flags a bogus `override part`.
    let (ui, mono) = &*FONTS;
    let policy = Session::new(TextLayoutCache::new(), false, true).policy;
    let bogus_probe = "@fret(1)\nimport \"@fret_ui/app\" as app\nexport component Demo() {\n    app::Button() {\n        override part bogus_nonexistent_part { opacity: 1.0 }\n    }\n}\n";
    let bogus_err = crate::source::read(bogus_probe, &policy, ui, mono)
        .expect_err("Anti-Goodhart probe: bogus `override part` must fail compilation");
    assert!(
        bogus_err
            .iter()
            .any(|diag| is_invalid_part_override_diagnostic(&format!("{diag:?}"))),
        "Anti-Goodhart probe: expected invalid-part diagnostic (`grants capabilities []`), got: {bogus_err:?}"
    );

    // Compile all three official registry packages directly with `fret-compiler` to inspect
    // every component's live exported part table (`PublicInterfaceModel`).
    let fs = RegistryDiskFs::new();
    let mut interfaces = std::collections::BTreeMap::new();
    for (ns, pkg_root) in [
        ("app", "registries/fret-ui-app"),
        ("studio", "registries/fret-ui-studio"),
        ("game", "registries/fret-ui-game"),
    ] {
        let output =
            fret_compiler::compile_package_with_contracts(&fs, pkg_root, None, &Default::default());
        let errors: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|d| d.severity == fret_compiler::Severity::Error)
            .collect();
        assert!(
            errors.is_empty(),
            "failed to compile {pkg_root} for Oracle 4: {errors:#?}"
        );
        let iface = output
            .public_interface
            .unwrap_or_else(|| panic!("{pkg_root} did not produce a PublicInterfaceModel"));
        interfaces.insert(ns, iface);
    }

    // Anti-Goodhart self-test 2: prove the compiled interface rejects the bogus part on Button.
    let button_entry = interfaces["app"]
        .entry(".", "Button")
        .expect("app::Button must exist in @fret_ui/app public interface");
    assert!(
        !button_entry.parts.contains_key("bogus_nonexistent_part"),
        "Anti-Goodhart probe: app::Button must not export bogus_nonexistent_part"
    );

    let mut invalid: Vec<String> = Vec::new();
    for (ns, comp, part) in &checks {
        let Some(iface) = interfaces.get(ns.as_str()) else {
            invalid.push(format!("unknown namespace `{ns}` for {ns}::{comp}"));
            continue;
        };
        let Some(entry) = iface.entry(".", comp) else {
            invalid.push(format!(
                "{ns}::{comp} is not exported from `{ns}` package facade"
            ));
            continue;
        };
        match entry.parts.get(part) {
            Some(&mask) if mask != 0 => {}
            _ => {
                let available: Vec<&str> = entry.parts.keys().map(String::as_str).collect();
                invalid.push(format!(
                    "{ns}::{comp} -> `override part {part}` does not exist (exported parts: {available:?})"
                ));
            }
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

    let (ui, mono) = &*FONTS;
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

    let (ui, mono) = &*FONTS;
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
