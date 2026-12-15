//! Check the effective stack so one skin can supply another skin's border or feedback.

use super::super::{LinkedProgram, PackageManifest};
use super::{
    AstNode, BTreeSet, Expr, K, LintLevel, Lints, PRESSED, Rule, Source, SyntaxNode, ast,
    border_shorthand, name, record_fields, skin_rules, skins,
};

const COLOR: &str = "border_color_without_border_width";
const SHIFT: &str = "state_border_width_shift";
const PRESS: &str = "pressed_shadowed_by_state";

pub(in super::super) fn check_composition(manifest: &PackageManifest) -> bool {
    [COLOR, SHIFT, PRESS]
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

impl Lints<'_, '_> {
    pub(in super::super) fn standalone_skin(&mut self, skin: &ast::Skin) {
        let items = skins::declaration(self.source, skin);
        self.composed_states(skin.syntax(), Some(&skin_rules(&items)), &[]);
    }

    fn report_state(&mut self, code: &'static str, rule: &Rule, host: &SyntaxNode, message: &str) {
        let site = if rule.module == self.source.module {
            &rule.site
        } else {
            host
        };
        if self.reported_states.insert((code, site.range().start)) {
            self.emit(code, site, message);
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
