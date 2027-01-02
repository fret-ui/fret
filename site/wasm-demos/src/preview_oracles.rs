//! Automated runtime QA oracles across all 25 site component library previews.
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
        entries.len() >= 25,
        "expected at least 25 component library previews, found {}",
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

/// Oracle 1: Every visible, enabled interactive control across all 25 previews at 390/768/1280px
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

/// Oracle 4: Every `override part <name>` documented in `site/components/catalog.js`'s `skin`
/// snippets must reference an actual exported part on that kit component (verified against the
/// live `fret-compiler` registry contracts, never stale docs!).
#[test]
fn catalog_skin_override_parts_exist() {
    let catalog_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../components/catalog.js");
    let catalog_src = std::fs::read_to_string(&catalog_path).expect("read catalog.js");

    // Extract `(namespace, Component, part_name)` pairs from each `skin: ` template block.
    let mut checks: Vec<(String, String, String)> = Vec::new();
    let mut cursor = catalog_src.as_str();
    while let Some(idx) = cursor.find("skin: `") {
        let rest = &cursor[idx + 7..];
        let Some(end) = rest.find("`,") else {
            break;
        };
        let block = &rest[..end];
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
                    if comp.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && after[comp.len()..].starts_with('(')
                    {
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
        checks.len() >= 15,
        "expected >= 15 `override part` snippets in catalog.js, found {}",
        checks.len()
    );

    // Compile each component's real `override part` check through Session's built-in compiler.
    let (ui, mono) = &*FONTS;
    let mut invalid: Vec<String> = Vec::new();
    for (ns, comp, part) in &checks {
        let pkg = match ns.as_str() {
            "app" => "@fret_ui/app",
            "studio" => "@fret_ui/studio",
            "game" => "@fret_ui/game",
            _ => continue,
        };
        let snippet = format!(
            "@fret(1)\nimport \"{pkg}\" as {ns}\nexport component Demo() {{\n    {ns}::{comp}() {{\n        override part {part} {{ opacity: 1.0 }}\n    }}\n}}\n"
        );
        let mut session = Session::new(ui.to_vec(), mono.to_vec(), "gallery", true);
        let report = session.reload(&snippet);
        for diag in &report.diagnostics {
            if diag.message.contains("unknown part")
                || diag.message.contains("has no exported part")
                || diag.message.contains("does not export part")
                || diag.code == "E414"
            {
                invalid.push(format!(
                    "{ns}::{comp} -> `override part {part}`: [{}] {}",
                    diag.code, diag.message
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
