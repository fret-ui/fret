//! Logical-edge checks for layouts that can run in RTL.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::PackageRole;

use super::sizing::{SkinValue, resting_property};
use super::{
    AstNode, Expr, K, Lints, PackageManifest, SyntaxNode, actual_value, ast, dot, key, name,
    ungroup,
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

fn direction(inherited_rtl: bool, value: Option<&Expr>) -> bool {
    match value.and_then(dot).as_deref() {
        Some("rtl") => true,
        Some("ltr") => false,
        _ => inherited_rtl,
    }
}

impl Lints<'_, '_> {
    pub(super) fn physical_node(
        &mut self,
        node: &ast::Node,
        callee: Option<&ast::Component>,
        inherited_rtl: bool,
    ) -> bool {
        let rtl = match resting_property(self.source, node, &["direction"]) {
            Some(SkinValue::Value((_, value))) => direction(inherited_rtl, Some(&value)),
            _ => inherited_rtl,
        };
        if rtl {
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
                    self.physical_diagnostic(arg.syntax());
                }
            }
        }
        if let Some(body) = node.body() {
            self.physical_properties(body.syntax(), rtl);
        }
        rtl
    }

    fn physical_diagnostic(&mut self, site: &SyntaxNode) {
        self.emit(
            "physical_edge_in_rtl_project",
            site,
            "use a logical start or end edge for this RTL layout",
        );
    }

    pub(super) fn physical_properties(&mut self, body: &SyntaxNode, inherited_rtl: bool) {
        let properties = || body.children().filter_map(ast::Property::cast);
        let local_direction = properties()
            .filter(|property| key(property.key()).as_deref() == Some("direction"))
            .filter_map(|property| property.value())
            .last();
        let rtl = direction(inherited_rtl, local_direction.as_ref());
        if rtl {
            for property in properties() {
                if let (Some(key), Some(value)) = (key(property.key()), property.value())
                    && physical_edge(&key, &value)
                {
                    self.physical_diagnostic(property.syntax());
                }
            }
        }
        for block in body.children() {
            if matches!(
                block.kind(),
                K::WhenBlock
                    | K::SkinBody
                    | K::SkinLeafBody
                    | K::PartSkin
                    | K::ModBody
                    | K::ModPart
                    | K::ModPartBody
            ) {
                self.physical_properties(&block, rtl);
            }
        }
    }
}
