//! Check the effective stack so one skin can supply another skin's border or feedback.

use super::super::{LinkedProgram, PackageManifest};
use super::{
    AstNode, BTreeSet, ColorStack, Expr, Guard, K, LintLevel, Lints, PRESSED, Rule, Source,
    SyntaxNode, TransitionDuration, ValueBranch, ast, border_shorthand, name, record_fields,
    skin_color_stack, skin_rules, skins,
};

const COLOR: &str = "border_color_without_border_width";
const SHIFT: &str = "state_border_width_shift";
const MASKED_COLOR: &str = "border_color_masked_by_gradient";
const PRESS: &str = "pressed_shadowed_by_state";
const DESYNC_BG_COLOR: &str = "desynced_bg_color_transition";

pub(in super::super) fn check_composition(manifest: &PackageManifest) -> bool {
    [COLOR, SHIFT, MASKED_COLOR, PRESS, DESYNC_BG_COLOR]
        .into_iter()
        .any(|rule| manifest.lints.effective_level(rule) != Some(LintLevel::Allow))
}

// Check referenced skins at their uses only. A color-only layer can legitimately
// rely on a sibling layer or an inline width, including across module boundaries.
pub(in super::super) fn referenced_skins(program: &LinkedProgram) -> BTreeSet<(usize, u32)> {
    let mut referenced = BTreeSet::new();
    if program
        .packages
        .iter()
        .any(|package| check_composition(&package.manifest))
    {
        for &module in program.emission_modules() {
            let Some(linked) = program.modules.get(module) else {
                continue;
            };
            let source = Source { program, module };
            for item in linked.ast.syntax().descendants() {
                if matches!(item.kind(), K::NameExpr | K::CallExpr | K::SkinSpread)
                    && let Some(reference) = ast::child::<ast::Name>(&item)
                    && let Some((origin, definition)) = source.resolve(&name(reference))
                    && definition.kind() == K::Skin
                {
                    referenced.insert(origin.at(definition));
                }
            }
        }
    }
    referenced
}

fn border_field(rule: &Rule, field: &str) -> Option<(u8, Expr)> {
    let key = rule.key.as_str();
    let (edge, value) = if border_shorthand(key) {
        let (_, value) = record_fields(&rule.value).find(|(name, _)| name == field)?;
        (key, value)
    } else {
        (
            key.strip_suffix(field)?.strip_suffix('_')?,
            rule.value.clone(),
        )
    };
    let side = edge.strip_prefix("border")?.trim_start_matches('_');
    Some((super::edge_mask(side), value))
}

fn definite_gradient(source: Source<'_>, value: Expr, depth: usize) -> bool {
    if depth >= 16 {
        return false;
    }
    match super::ungroup(value) {
        Some(Expr::Call(call)) => call.name().map(name).is_some_and(|tag| {
            matches!(
                tag.as_str(),
                "linear_gradient" | "radial_gradient" | "conic_gradient"
            ) || source.resolve(&tag).is_some_and(|(_, decl)| {
                ast::FnDecl::cast(decl.clone())
                    .and_then(|function| function.return_type())
                    .is_some_and(|ty| {
                        !ty.is_nullable() && ty.name().map(name).as_deref() == Some("Gradient")
                    })
            })
        }),
        Some(Expr::Name(value)) => value
            .name()
            .map(name)
            .and_then(|tag| source.resolve(&tag))
            .is_some_and(|(origin, decl)| {
                ast::ConstDecl::cast(decl.clone())
                    .and_then(|constant| constant.value())
                    .is_some_and(|value| definite_gradient(origin, value, depth + 1))
            }),
        Some(Expr::Ternary(choice)) => skins::Bindings::default()
            .ternary_branches(&choice)
            .all(|value| definite_gradient(source, value, depth + 1)),
        Some(Expr::Match(choice)) => skins::Bindings::default()
            .match_branches(&choice)
            .all(|value| definite_gradient(source, value, depth + 1)),
        _ => false,
    }
}

struct Width<'a> {
    rule: &'a Rule,
    edges: u8,
    value: Expr,
    zero: bool,
}

// Walk the cascade backwards. Earlier widths are visible only where no later
// assignment (including zero) covers the same edge and guard.
fn visible_border(color: &Rule, edges: u8, widths: &[Width<'_>]) -> bool {
    (0..8).any(|bit| {
        let edge = 1 << bit;
        if edges & edge == 0 {
            return false;
        }
        let mut covering = Vec::new();
        for width in widths.iter().rev().filter(|width| width.edges & edge != 0) {
            let Some(overlap) = color.guard.and(&width.rule.guard) else {
                // An over-budget intersection cannot prove the color is dead.
                return true;
            };
            if !width.zero && !overlap.is_covered_by(&covering) {
                return true;
            }
            covering.push(width.rule.guard.clone());
        }
        false
    })
}

fn shadows_press(backgrounds: &[&Rule], i: usize) -> bool {
    let later = backgrounds[i];
    if later.guard.is_unconditional() || later.guard.requires(PRESSED) || later.selection() {
        return false;
    }
    backgrounds[..i].iter().any(|earlier| {
        if !earlier.guard.requires(PRESSED)
            || earlier.value.syntax().text().trim() == later.value.syntax().text().trim()
        {
            return false;
        }
        let Some(overlap) = earlier.guard.and(&later.guard) else {
            return false;
        };
        if overlap.is_empty() {
            return false;
        }
        let covering = backgrounds[i + 1..]
            .iter()
            .map(|rule| rule.guard.clone())
            .collect::<Vec<_>>();
        !overlap.is_covered_by(&covering)
    })
}

fn strip_noop_branches(branches: Vec<ValueBranch>) -> Vec<ValueBranch> {
    // Drop any conditional assignment that writes the exact same value already winning
    // on every sub-state of its guard (e.g. `when .checked && .disabled { bg: raised }`
    // when the resting base `bg` is already `raised` and `.hover`/`.pressed` exclude `.disabled`).
    let mut kept: Vec<ValueBranch> = Vec::with_capacity(branches.len());
    for branch in branches {
        let mut remaining = branch.guard.clone();
        let mut changes = false;
        for prior in kept.iter().rev() {
            if remaining.is_empty() {
                break;
            }
            if !remaining.overlaps(&prior.guard) {
                continue;
            }
            if prior.value != branch.value {
                changes = true;
                break;
            }
            remaining = remaining.difference(std::slice::from_ref(&prior.guard));
        }
        if changes || !remaining.is_empty() {
            kept.push(branch);
        }
    }
    kept
}

type WinningBranches<'a> = Vec<(Guard, &'a str, &'a Guard)>;
type ValuePool<'a> = Vec<(Guard, Option<&'a str>)>;

fn winning_regions<'a>(
    branches: &'a [ValueBranch],
    unconditional: &'a Guard,
) -> (WinningBranches<'a>, ValuePool<'a>) {
    let mut winners = Vec::new();
    let mut pool = Vec::new();
    for (i, branch) in branches.iter().enumerate() {
        let later: Vec<_> = branches[i + 1..]
            .iter()
            .map(|next| next.guard.clone())
            .collect();
        let win = branch.guard.difference(&later);
        if !win.is_empty() {
            pool.push((win.clone(), Some(branch.value.as_str())));
            winners.push((win, branch.value.as_str(), &branch.guard));
        }
    }
    let all: Vec<_> = branches.iter().map(|b| b.guard.clone()).collect();
    let default_region = unconditional.difference(&all);
    if !default_region.is_empty() {
        pool.push((default_region, None));
    }
    (winners, pool)
}

fn order_cascade<T>(
    mut skin: Vec<T>,
    inline: Vec<T>,
    has_skin: bool,
    response: impl Fn(&T) -> bool,
) -> Vec<T> {
    skin.extend(inline);
    if has_skin {
        skin.sort_by_key(response);
    }
    skin
}

impl Lints<'_, '_> {
    pub(in super::super) fn standalone_skin(&mut self, skin: &ast::Skin) {
        let items = skins::declaration(self.source, skin);
        let rules = skin_rules(&items);
        self.composed_states(skin.syntax(), Some(&rules), &[]);
        self.public_skin_transitions_items(skin.syntax(), &items);
    }

    pub(in super::super) fn public_skin_transitions(&mut self, skin: &ast::Skin) {
        if !self.enabled(DESYNC_BG_COLOR) {
            return;
        }
        let items = skins::declaration(self.source, skin);
        self.public_skin_transitions_items(skin.syntax(), &items);
    }

    fn public_skin_transitions_items(&mut self, host: &SyntaxNode, items: &[skins::Item<'_>]) {
        if !self.enabled(DESYNC_BG_COLOR) {
            return;
        }
        let mut stack = ColorStack::default();
        skin_color_stack(items, &Guard::default(), &mut stack);
        self.check_desynced_bg_color(host, stack, ColorStack::default(), true);
    }

    pub(in super::super) fn report_at(
        &mut self,
        code: &'static str,
        module: usize,
        site: &SyntaxNode,
        host: &SyntaxNode,
        message: &str,
    ) {
        let target = if module == self.source.module {
            site
        } else {
            host
        };
        if self.reported_states.insert((code, target.range().start)) {
            self.emit(code, target, message);
        }
    }

    fn report_state(&mut self, code: &'static str, rule: &Rule, host: &SyntaxNode, message: &str) {
        self.report_at(code, rule.module, &rule.site, host, message);
    }

    fn check_border_gradient(&mut self, host: &SyntaxNode, rules: &[&Rule]) {
        let gradients: Vec<_> = rules
            .iter()
            .copied()
            .filter(|rule| rule.key == "border_gradient")
            .collect();
        for (index, base) in gradients.iter().enumerate() {
            if base.guard.response()
                || !definite_gradient(
                    Source {
                        program: self.source.program,
                        module: base.module,
                    },
                    base.value.clone(),
                    0,
                )
            {
                continue;
            }
            // A winning override satisfies the rule whether it clears the
            // gradient or supplies the state's own gradient feedback.
            let overrides: Vec<_> = gradients[index + 1..]
                .iter()
                .map(|rule| rule.guard.clone())
                .collect();
            for (i, rule) in rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.guard.response())
            {
                let Some((edges, color)) = border_field(rule, "color") else {
                    continue;
                };
                let Some(active) = rule.guard.and(&base.guard) else {
                    continue;
                };
                if active.is_covered_by(&overrides) {
                    continue;
                }
                // A selected treatment can deliberately yield to independent
                // press feedback. Require its restatement to cover selection
                // throughout the non-pressed region.
                let non_pressed = active.difference(&[Guard::bit(PRESSED)]);
                let selection_yields_to_press = rule.selection()
                    && !non_pressed.is_empty()
                    && rules[i + 1..].iter().any(|later| {
                        non_pressed.is_covered_by(std::slice::from_ref(&later.guard))
                            && later.guard.is_covered_by(&overrides)
                            && border_field(later, "color").is_some_and(
                                |(later_edges, later_color)| {
                                    later_edges == edges
                                        && later_color.syntax().text().trim()
                                            == color.syntax().text().trim()
                                },
                            )
                    });
                if !selection_yields_to_press {
                    self.report_state(MASKED_COLOR, rule, host, "the resting border_gradient takes precedence over this state border color. Clear it with border_gradient: null or supply a state gradient");
                }
            }
        }
    }

    pub(super) fn check_desynced_bg_color(
        &mut self,
        host: &SyntaxNode,
        skin: ColorStack,
        inline: ColorStack,
        has_skin: bool,
    ) {
        if !self.enabled(DESYNC_BG_COLOR) {
            return;
        }
        let transitions = order_cascade(skin.transitions, inline.transitions, has_skin, |t| {
            t.guard.response()
        });
        // Only provably `0ms` transitions cancel earlier non-zero/unknown transitions.
        // Leaving a `when` block whose own `0ms` override stops applying still falls back
        // to the base `.bg` transition region.
        let live_nonzero: Vec<_> = transitions
            .iter()
            .enumerate()
            .filter_map(|(i, transition)| {
                if !transition.duration.maybe_nonzero() {
                    return None;
                }
                let later_zero: Vec<_> = transitions[i + 1..]
                    .iter()
                    .filter(|next| next.duration == TransitionDuration::Zero)
                    .map(|next| next.guard.clone())
                    .collect();
                let effective = transition.guard.difference(&later_zero);
                (!effective.is_empty()).then_some((effective, transition))
            })
            .collect();
        if live_nonzero.is_empty() {
            return;
        }
        let bg_branches = strip_noop_branches(order_cascade(skin.bg, inline.bg, has_skin, |b| {
            b.guard.response()
        }));
        let color_branches =
            strip_noop_branches(order_cascade(skin.color, inline.color, has_skin, |c| {
                c.guard.response()
            }));
        let uncond = Guard::default();
        let (bg_winners, bg_pool) = winning_regions(&bg_branches, &uncond);
        let (color_winners, color_pool) = winning_regions(&color_branches, &uncond);
        for (win_b, val_b, orig_b) in &bg_winners {
            if orig_b.is_unconditional() {
                continue;
            }
            for (win_c, val_c, orig_c) in &color_winners {
                if orig_c.is_unconditional() {
                    continue;
                }
                let Some(win) = win_b.and(win_c) else {
                    continue;
                };
                if win.is_empty() {
                    continue;
                }
                for (cur, flipped) in orig_b.flipped_shared_neighbors(orig_c, &win) {
                    for (wb_alt, vb_alt) in &bg_pool {
                        if *vb_alt == Some(*val_b) {
                            continue;
                        }
                        let Some(r1) = flipped.and(wb_alt) else {
                            continue;
                        };
                        if r1.is_empty() {
                            continue;
                        }
                        for (wc_alt, vc_alt) in &color_pool {
                            if *vc_alt == Some(*val_c) {
                                continue;
                            }
                            let Some(r2) = r1.and(wc_alt) else {
                                continue;
                            };
                            if r2.is_empty() {
                                continue;
                            }
                            if let Some((_, transition)) = live_nonzero
                                .iter()
                                .find(|(tg, _)| tg.overlaps(&cur) || tg.overlaps(&r2))
                            {
                                self.report_at(
                                    DESYNC_BG_COLOR,
                                    transition.module,
                                    &transition.site,
                                    host,
                                    "this non-zero `.bg` transition lags behind a simultaneous conditional `bg` and `color` change; remove the `.bg` transition or override it unconditionally to `0ms` so background and foreground switch on the same frame",
                                );
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) fn composed_states(
        &mut self,
        host: &SyntaxNode,
        skin: Option<&[Rule]>,
        inline: &[Rule],
    ) {
        // Even an empty skin enables both passes. Preserve source order within
        // each pass, and across all inline rules on an unskinned node.
        let mut ordered: Vec<_> = skin.unwrap_or_default().iter().chain(inline).collect();
        if skin.is_some() {
            ordered.sort_by_key(|rule| rule.guard.response());
        }
        if self.enabled(MASKED_COLOR) {
            self.check_border_gradient(host, &ordered);
        }
        let rules = ordered.iter().copied();
        if self.enabled(PRESS) {
            let backgrounds: Vec<_> = rules.clone().filter(|rule| rule.key == "bg").collect();
            for (i, rule) in backgrounds.iter().enumerate() {
                if shadows_press(&backgrounds, i) {
                    self.report_state(PRESS, rule, host, "this background masks pressed feedback. Add `&& !.pressed` or restore the pressed background after this rule");
                }
            }
        }
        let program = self.source.program;
        let origin = |rule: &Rule| Source {
            program,
            module: rule.module,
        };
        if !self.enabled(COLOR) && !self.enabled(SHIFT) {
            return;
        }
        let widths: Vec<_> = rules
            .clone()
            .filter_map(|rule| {
                let (edges, value) = border_field(rule, "width")?;
                let zero = self
                    .length_tokens
                    .all(origin(rule), &value, |(n, _)| n == 0.0);
                Some(Width {
                    rule,
                    edges,
                    value,
                    zero,
                })
            })
            .collect();
        if self.enabled(COLOR) {
            for rule in rules {
                if let Some((edges, _)) = border_field(rule, "color")
                    && !visible_border(rule, edges, &widths)
                {
                    self.report_state(COLOR, rule, host, "this border color has no visible width. Reserve a non-zero border width at rest or remove the color");
                }
            }
        }
        if self.enabled(SHIFT) {
            for width in &widths {
                let rule = width.rule;
                if !rule.guard.has_visual_state() {
                    continue;
                }
                // A compound response can imply a data guard on a resting width.
                let changed = (0..8).any(|bit| {
                    let mask = 1 << bit;
                    if width.edges & mask == 0 {
                        return false;
                    }
                    let resting = widths.iter().rev().find(|base| {
                        base.edges & mask != 0
                            && !base.rule.guard.response()
                            && rule
                                .guard
                                .is_covered_by(std::slice::from_ref(&base.rule.guard))
                    });
                    match resting {
                        Some(base) => {
                            base.value.syntax().text().trim() != width.value.syntax().text().trim()
                                && (base.rule.module != rule.module
                                    || !self.length_tokens.same(
                                        origin(rule),
                                        &base.value,
                                        &width.value,
                                    ))
                        }
                        None => !width.zero,
                    }
                });
                if changed {
                    self.report_state(SHIFT, rule, host, "changing border width shifts layout. Reserve the width at rest and vary border_color or use an outline");
                }
            }
        }
    }
}
