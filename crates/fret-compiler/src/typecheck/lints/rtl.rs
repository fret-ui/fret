//! Logical-edge checks for layouts that can run in RTL.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::PackageRole;

use super::sizing::{SkinValue, inline_property, skin_property};
use super::{
    AstNode, Expr, K, Lints, PackageManifest, Source, SyntaxNode, actual, actual_value, ast, dot,
    key, name, skins, ungroup,
};

fn rtl_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default().to_ascii_lowercase();
    if let Some(script) = parts
        .take_while(|part| part.len() > 1)
        .find(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return matches!(
            script.to_ascii_lowercase().as_str(),
            "arab" | "hebr" | "thaa" | "syrc" | "nkoo" | "adlm" | "rohg" | "mand" | "samr"
        );
    }
    matches!(
        language.as_str(),
        "ar" | "arc"
            | "ckb"
            | "dv"
            | "fa"
            | "he"
            | "iw"
            | "ks"
            | "nqo"
            | "ps"
            | "sd"
            | "syr"
            | "ug"
            | "ur"
            | "yi"
    )
}

pub(super) fn rtl_package(manifest: &PackageManifest) -> bool {
    manifest.role == PackageRole::Library
        || manifest.i18n.as_ref().is_some_and(|i18n| {
            i18n.locales.iter().any(|locale| rtl_locale(locale))
                || i18n
                    .canonical
                    .rsplit('/')
                    .next()
                    .and_then(|file| file.strip_suffix(".ftl"))
                    .is_some_and(rtl_locale)
        })
}

fn physical_edge(property: &str, value: &Expr) -> bool {
    if matches!(property, "left" | "right") {
        return true;
    }
    if property == "anchor" {
        return match ungroup(value.clone()) {
            Some(Expr::Ternary(conditional)) => conditional
                .operands()
                .skip(1)
                .any(|branch| physical_edge(property, &branch)),
            _ => dot(value)
                .is_some_and(|name| name.split('_').any(|part| matches!(part, "left" | "right"))),
        };
    }
    if ["pad_", "padding_", "margin_", "border_", "radius_"]
        .iter()
        .any(|prefix| property.starts_with(prefix))
        && property
            .split('_')
            .any(|part| matches!(part, "left" | "right"))
    {
        return true;
    }
    matches!(
        property,
        "pad" | "padding" | "margin" | "border" | "radius" | "bg_image"
    ) && value
        .syntax()
        .descendants()
        .filter_map(ast::RecordField::cast)
        .any(|field| {
            key(field.key())
                .is_some_and(|key| key.split('_').any(|part| matches!(part, "left" | "right")))
        })
}

fn direction(inherited: bool, value: Expr, bindings: &skins::Bindings) -> bool {
    match ungroup(value) {
        Some(Expr::Ternary(value)) => {
            let mut operands = value.operands();
            if let Some(test) = operands
                .next()
                .and_then(|test| bindings.guard(test, &|_| None))
            {
                operands
                    .nth(usize::from(!test))
                    .map_or(inherited, |value| direction(inherited, value, bindings))
            } else {
                operands.any(|value| direction(inherited, value, bindings))
            }
        }
        Some(Expr::Match(value)) => value
            .arms()
            .filter_map(|arm| arm.value())
            .any(|value| direction(inherited, value, bindings)),
        Some(value) => match dot(&value).as_deref() {
            Some("rtl") => true,
            Some("ltr") => false,
            _ => inherited,
        },
        None => inherited,
    }
}

fn block_direction(body: &SyntaxNode, inherited: bool, bindings: &skins::Bindings) -> Option<bool> {
    body.children()
        .filter_map(ast::Property::cast)
        .filter(|property| key(property.key()).as_deref() == Some("direction"))
        .filter_map(|property| property.value())
        .last()
        .map(|value| direction(inherited, value, bindings))
}

fn when_direction(
    when: &ast::WhenBlock,
    inherited: bool,
    rtl: bool,
    bindings: &skins::Bindings,
) -> bool {
    let active = when
        .condition()
        .and_then(|condition| bindings.guard(condition, &|_| None));
    if active == Some(false) {
        return rtl;
    }
    let inside = block_direction(when.syntax(), inherited, bindings).unwrap_or(rtl);
    let inside = when
        .items()
        .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()))
        .fold(inside, |rtl, when| {
            when_direction(&when, inherited, rtl, bindings)
        });
    inside || active.is_none() && rtl
}

#[derive(Clone, Copy)]
struct Direction {
    inherited: bool,
    rtl: bool,
}

impl Lints<'_, '_> {
    pub(super) fn physical_node(
        &mut self,
        node: &ast::Node,
        callee: Option<&ast::Component>,
        inherited: bool,
    ) -> bool {
        let bindings = skins::Bindings::default();
        let variants = actual(node, "skin").map_or_else(
            || vec![Vec::new()],
            |skin| skins::variants(self.source, skin),
        );
        let mut any_rtl = false;
        for items in variants {
            let resting = inline_property(node, &["direction"])
                .or_else(|| match skin_property(&items, &["direction"]) {
                    Some(SkinValue::Value((_, value))) => Some(value),
                    _ => None,
                })
                .map_or(inherited, |value| direction(inherited, value, &bindings));
            let skin_rtl = items
                .iter()
                .filter_map(|item| {
                    Some((ast::WhenBlock::cast(item.syntax.clone()?)?, &item.bindings))
                })
                .fold(resting, |rtl, (when, bindings)| {
                    when_direction(&when, inherited, rtl, bindings)
                });
            let rtl = node
                .items()
                .filter_map(|item| ast::WhenBlock::cast(item.syntax().clone()))
                .fold(skin_rtl, |rtl, when| {
                    when_direction(&when, inherited, rtl, &bindings)
                });
            let directions = Direction { inherited, rtl };
            for item in items {
                if item.public
                    && item
                        .source
                        .package()
                        .and_then(|id| item.source.program.packages.get(id))
                        .is_some_and(|package| rtl_package(&package.manifest))
                {
                    // Public skins are also checked at declaration with unknown callers.
                    continue;
                }
                self.physical_skin_item(&item, directions);
            }
            if let Some(body) = node.body() {
                self.physical_block(self.source, body.syntax(), &bindings, directions);
            }
            any_rtl |= rtl;
        }
        if any_rtl {
            for arg in node.actuals().iter().flat_map(ast::Actuals::arguments) {
                if let (Some(property), Some(value)) = (key(arg.key()), actual_value(&arg))
                    && physical_edge(&property, &value)
                    && !callee
                        .and_then(ast::Component::parameters)
                        .is_some_and(|params| {
                            params
                                .parameters()
                                .any(|param| param.name().map(name).as_ref() == Some(&property))
                        })
                {
                    self.physical_diagnostic(self.source, arg.syntax());
                }
            }
        }
        any_rtl
    }

    fn physical_diagnostic(&mut self, source: Source<'_>, site: &SyntaxNode) {
        let Some(module) = source.program.modules.get(source.module) else {
            return;
        };
        let Some(package) = source.program.packages.get(module.package) else {
            return;
        };
        let range = site.range();
        let span = Some((range.start, range.end));
        let code = "physical_edge_in_rtl_project";
        if !self
            .diagnostics
            .iter()
            .any(|prior| prior.code == code && prior.path == module.path && prior.span == span)
        {
            self.diagnostics
                .extend(crate::CompilerDiagnostic::from_lint(
                    &package.manifest.lints,
                    code,
                    &module.path,
                    span,
                    "use a logical start or end edge for this RTL layout",
                ));
        }
    }

    pub(super) fn physical_skin(&mut self, skin: &ast::Skin) {
        let items = skins::declaration(self.source, skin);
        let bindings = skins::Bindings::default();
        let resting = match skin_property(&items, &["direction"]) {
            Some(SkinValue::Value((_, value))) => direction(true, value, &bindings),
            _ => true,
        };
        let rtl = items
            .iter()
            .filter_map(|item| Some((ast::WhenBlock::cast(item.syntax.clone()?)?, &item.bindings)))
            .fold(resting, |rtl, (when, bindings)| {
                when_direction(&when, true, rtl, bindings)
            });
        for item in items {
            self.physical_skin_item(
                &item,
                Direction {
                    inherited: true,
                    rtl,
                },
            );
        }
    }

    fn physical_property(&mut self, source: Source<'_>, property: &ast::Property) {
        if let (Some(key), Some(value)) = (key(property.key()), property.value())
            && physical_edge(&key, &value)
        {
            self.physical_diagnostic(source, property.syntax());
        }
    }

    fn physical_skin_item(&mut self, item: &skins::Item<'_>, direction: Direction) {
        let Some(syntax) = &item.syntax else { return };
        if let Some(property) = ast::Property::cast(syntax.clone()) {
            if direction.rtl {
                self.physical_property(item.source, &property);
            }
        } else {
            self.physical_block(item.source, syntax, &item.bindings, direction);
        }
    }

    pub(super) fn physical_mod(&mut self, body: &SyntaxNode) {
        self.physical_block(
            self.source,
            body,
            &skins::Bindings::default(),
            Direction {
                inherited: true,
                rtl: true,
            },
        );
    }

    fn physical_block(
        &mut self,
        source: Source<'_>,
        body: &SyntaxNode,
        bindings: &skins::Bindings,
        mut direction: Direction,
    ) {
        if let Some(when) = ast::WhenBlock::cast(body.clone()) {
            if when
                .condition()
                .and_then(|test| bindings.guard(test, &|_| None))
                == Some(false)
            {
                return;
            }
            if let Some(rtl) = block_direction(body, direction.inherited, bindings) {
                direction.rtl = rtl;
            }
        } else if matches!(body.kind(), K::SkinLeafBody | K::ModPartBody)
            && let Some(rtl) = block_direction(body, direction.inherited, bindings)
        {
            direction.rtl = rtl;
        }
        if direction.rtl {
            for property in body.children().filter_map(ast::Property::cast) {
                self.physical_property(source, &property);
            }
        }
        for block in body.children() {
            if matches!(
                block.kind(),
                K::WhenBlock
                    | K::PartSkin
                    | K::SkinLeafBody
                    | K::ModBody
                    | K::ModPart
                    | K::ModPartBody
            ) {
                self.physical_block(source, &block, bindings, direction);
            }
        }
    }
}
