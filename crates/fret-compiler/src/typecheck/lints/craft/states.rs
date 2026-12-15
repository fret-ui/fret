//! Check the effective stack so one skin can supply another skin's border or feedback.

use super::super::{LinkedProgram, PackageManifest};
use super::{
    AstNode, BTreeSet, DISABLED, Expr, HOVER, K, LintLevel, Lints, PRESSED, Rule, SELECTED, Source,
    SyntaxNode, ast, border_shorthand, guards::FOCUSED, name, record_fields, skin_rules, skins,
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

fn border_width(rule: &Rule) -> Option<(u8, Expr)> {
    let key = rule.key.as_str();
    let (edge, width) = if border_shorthand(key) {
        let (_, width) = record_fields(&rule.value).find(|(field, _)| field == "width")?;
        (key, width)
    } else {
        (key.strip_suffix("_width")?, rule.value.clone())
    };
    let side = edge.strip_prefix("border")?.trim_start_matches('_');
    Some((super::edge_mask(side), width))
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
        self.composed_states(skin.syntax(), &skin_rules(&items), &[]);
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

    pub(super) fn composed_states(&mut self, host: &SyntaxNode, skin: &[Rule], inline: &[Rule]) {
        let rules = skin.iter().chain(inline);
        if self.enabled(PRESS) {
            let backgrounds: Vec<_> = rules.clone().filter(|rule| rule.key == "bg").collect();
            for (i, rule) in backgrounds.iter().enumerate() {
                if shadows_press(&backgrounds, i) {
                    self.report_state(PRESS, rule, host, "this background masks pressed feedback. Add `&& !.pressed` or restore the pressed background after this rule");
                }
            }
        }
        let widths: Vec<_> = rules
            .clone()
            .filter_map(|rule| {
                let (edge, width) = border_width(rule)?;
                Some((rule, edge, width))
            })
            .collect();
        let program = self.source.program;
        let origin = |rule: &Rule| Source {
            program,
            module: rule.module,
        };
        if self.enabled(COLOR)
            && widths.iter().all(|(rule, _, width)| {
                self.length_tokens
                    .all(origin(rule), width, |(n, _)| n == 0.0)
            })
        {
            for rule in rules.filter(|rule| rule.key == "border_color") {
                self.report_state(COLOR, rule, host, "border_color has no visible width. Reserve a non-zero border width at rest or remove the color");
            }
        }
        if self.enabled(SHIFT) {
            for (rule, edge, width) in &widths {
                if !rule
                    .guard
                    .includes(HOVER | DISABLED | FOCUSED | SELECTED | PRESSED)
                {
                    continue;
                }
                // Compare each affected side against the last resting assignment to it.
                let changed = (0..8).any(|bit| {
                    let mask = 1 << bit;
                    if edge & mask == 0 {
                        return false;
                    }
                    let resting = widths.iter().rev().find(|(base, sides, _)| {
                        base.guard.is_unconditional() && sides & mask != 0
                    });
                    match resting {
                        Some((base, _, value)) => {
                            value.syntax().text().trim() != width.syntax().text().trim()
                                && (base.module != rule.module
                                    || !self.length_tokens.same(origin(rule), value, width))
                        }
                        None => !self
                            .length_tokens
                            .all(origin(rule), width, |(n, _)| n == 0.0),
                    }
                });
                if changed {
                    self.report_state(SHIFT, rule, host, "changing border width shifts layout. Reserve the width at rest and vary border_color or use an outline");
                }
            }
        }
    }
}
