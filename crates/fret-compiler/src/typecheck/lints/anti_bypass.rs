use std::collections::BTreeSet;

use super::{
    AstNode, BuiltinDirective, Controller, Expr, K, Lints, actual, ast, component_call, dot,
    flow_roots, key, literal, milliseconds, name, named_argument, native_controller, sizing, skins,
    surfaces, text_layout,
};

const DURATION: &str = "no_raw_duration";
const SHELL: &str = "no_raw_interactive_shell";
const COPY: &str = "no_hardcoded_builtin_copy";
const CONTRAST: &str = "redundant_high_contrast_param";
const SQUARE: &str = "non_square_icon_button";

const UI_COPY_ARGS: &[&str] = &[
    "label",
    "title",
    "description",
    "placeholder",
    "a11y_label",
    "a11y_description",
    "aria_description",
    "tooltip",
    "empty_label",
    "cancel_label",
    "confirm_label",
    "close_label",
    "loading_text",
];

#[derive(Default)]
pub(super) struct ComponentConventions {
    pub(super) copy: bool,
    pub(super) shell: bool,
    wrapped_activation_roots: BTreeSet<u32>,
}

fn human_copy(text: &str) -> bool {
    let text = text.trim();
    if !text.bytes().any(|c| c.is_ascii_alphabetic()) || text.len() < 2 {
        return false;
    }
    if text.contains(['/', '\\', '_', '@']) {
        return false;
    }
    if text.contains(char::is_whitespace) {
        return true;
    }
    if text.trim_end_matches(['.', ':']).contains(['.', '-', ':']) {
        return false;
    }
    // Exclude non-translatable technical acronyms/color-space tokens (e.g. HSV, OKHSL, EV, sRGB,
    // OKLab) and universal SI/layout unit symbols (e.g. mm, px, dp).
    if text
        .bytes()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return false;
    }
    if text.bytes().skip(1).any(|c| c.is_ascii_uppercase()) {
        return false;
    }
    if matches!(
        text,
        "mm" | "cm" | "px" | "dp" | "em" | "ms" | "hz" | "kb" | "mb" | "gb" | "db" | "fps"
    ) {
        return false;
    }
    true
}

fn has_token_or_name_ref(expr: &Expr) -> bool {
    expr.syntax()
        .descendants()
        .any(|node| matches!(node.kind(), K::Query | K::NameExpr))
}

fn click_handler(node: &ast::Node) -> bool {
    node.items()
        .filter_map(|item| ast::On::cast(item.syntax().clone()))
        .any(|on| {
            on.event()
                .and_then(|event| event.identifier())
                .is_some_and(|event| event.text() == "click")
        })
}

fn primitive_button(component: &ast::Component) -> bool {
    component
        .name()
        .map(name)
        .is_some_and(|tag| matches!(tag.as_str(), "Button" | "IconButton"))
}

fn activation_controller(component: &ast::Component) -> bool {
    matches!(
        native_controller(component),
        Some(
            Controller::Button
                | Controller::HoldButton
                | Controller::Toggle
                | Controller::Switch
                | Controller::Checkbox
                | Controller::Rating
                | Controller::MenuItem
                | Controller::MenuItemCheckbox
                | Controller::MenuItemRadio
                | Controller::InputCapture
        )
    )
}

// A node attached as a named non-root part (e.g. `as part trigger`,
// `as export part close`, `as export part row`, `as export part option`) is
// projected by an owning controller or public part contract; wrapping it in
// `headless::Button` would trigger a controller projection conflict.
fn has_non_root_part(node: &ast::Node) -> bool {
    node.parts()
        .any(|part| key(part.name()).as_deref().is_some_and(|p| p != "root"))
}

fn raw_button_disallowed(source: super::Source<'_>, manifest: &crate::PackageManifest) -> bool {
    manifest.role == crate::PackageRole::Library
        || source.resolve("Button").is_some()
        || source.resolve("IconButton").is_some()
}

fn icon_button(source: super::Source<'_>, node: &ast::Node, tag: &str) -> bool {
    if tag == "button" {
        return !surfaces::has_content(node) && actual(node, "label").is_none();
    }
    let resolved =
        component_call(source, node).and_then(|(_, component)| component.name().map(name));
    match resolved.as_deref().unwrap_or(tag) {
        "IconButton" => true,
        "Button" => actual(node, "size").as_ref().and_then(dot).as_deref() == Some("Icon"),
        _ => false,
    }
}

fn single_axis_icon_override(source: super::Source<'_>, node: &ast::Node, tag: &str) -> bool {
    let inline_size = tag == "button"
        && sizing::inline_property(node, &["size"]).is_some_and(|expr| !skins::null(&expr));
    let inline_w = inline_size
        || sizing::inline_property(node, &["w"]).is_some_and(|expr| !skins::null(&expr));
    let inline_h = inline_size
        || sizing::inline_property(node, &["h"]).is_some_and(|expr| !skins::null(&expr));
    let Some(skin_expr) = sizing::inline_property(node, &["skin"]) else {
        return inline_w != inline_h;
    };
    let variants = skins::variants(source, skin_expr);
    if variants.is_empty() {
        return inline_w != inline_h;
    }
    variants.iter().any(|items| {
        let skin_w = sizing::skin_property(items, &["w", "size"]);
        let skin_h = sizing::skin_property(items, &["h", "size"]);
        if matches!(skin_w, Some(sizing::SkinValue::Unknown))
            || matches!(skin_h, Some(sizing::SkinValue::Unknown))
        {
            return inline_w != inline_h;
        }
        let has_w = inline_w
            || matches!(skin_w, Some(sizing::SkinValue::Value((_, expr))) if !skins::null(&expr));
        let has_h = inline_h
            || matches!(skin_h, Some(sizing::SkinValue::Value((_, expr))) if !skins::null(&expr));
        has_w != has_h
    })
}

impl Lints<'_, '_> {
    pub(super) fn raw_duration(&mut self, directive: &ast::DirectiveAttachment) {
        // `role = "mod"` packages are exempt because E613 requires static admission-checked
        // durations in Mod @transition / @animation directives rather than token queries.
        if self.enabled(DURATION)
            && self.manifest.role != crate::PackageRole::Mod
            && matches!(
                directive.builtin(),
                Some(BuiltinDirective::Transition | BuiltinDirective::Animation)
            )
            && let Some(duration) = named_argument(directive, "duration")
            && !has_token_or_name_ref(&duration)
            && milliseconds(self.source, &duration).is_some_and(|ms| ms > 0.0)
        {
            self.emit(
                DURATION,
                duration.syntax(),
                "use a Duration token for nonzero transition or animation timing",
            );
        }
    }

    fn copy(&mut self, value: Option<Expr>) {
        if let Some(value) = value
            && let Some(token) = literal(&value)
            && let Some(text) = fret_syntax::decode_string_literal(token.text())
            && human_copy(&text)
        {
            self.emit(
                COPY,
                value.syntax(),
                "localize built-in copy with t(...) or require a caller-supplied label",
            );
        }
    }

    fn contrast(
        &mut self,
        parameter: &impl AstNode,
        ident: Option<ast::Name>,
        ty: Option<ast::TypeExpr>,
    ) {
        if ident.map(name).as_deref() == Some("high_contrast")
            && ty.is_some_and(|ty| {
                !ty.is_nullable() && ty.name().map(name).as_deref() == Some("Bool")
            })
        {
            self.emit(
                CONTRAST,
                parameter.syntax(),
                "read $env.prefers_high_contrast or the theme contrast token directly",
            );
        }
    }

    pub(super) fn skin_contrast(&mut self, skin: &ast::Skin) {
        if self.enabled(CONTRAST) {
            for param in skin.parameters() {
                self.contrast(&param, param.name(), param.type_expr());
            }
        }
    }

    pub(super) fn component_conventions(
        &mut self,
        component: &ast::Component,
    ) -> ComponentConventions {
        let copy = self.enabled(COPY)
            && self.manifest.role == crate::PackageRole::Library
            && self.manifest.i18n.is_some()
            && component.visibility().is_some_and(|v| !v.is_package());
        let contrast = self.enabled(CONTRAST);
        if (copy || contrast)
            && let Some(params) = component.parameters()
        {
            for param in params.parameters() {
                if contrast {
                    self.contrast(&param, param.name(), param.type_expr());
                }
                if copy
                    && !param.name().map(name).is_some_and(|id| {
                        matches!(
                            id.as_str(),
                            "key"
                                | "id"
                                | "path"
                                | "icon"
                                | "url"
                                | "lang"
                                | "font_family"
                                | "visibility"
                                | "content_padding"
                                | "overscroll"
                                | "collision"
                                | "commit"
                                | "mode"
                                | "cue_haptic"
                        ) || id.ends_with("_key")
                            || id.ends_with("_id")
                    })
                {
                    self.copy(param.default_value());
                }
            }
        }
        let shell = self.enabled(SHELL) && !primitive_button(component);
        let wrapped_activation_roots = if shell
            && activation_controller(component)
            && let Some(body) = component.body()
        {
            flow_roots(body.syntax())
                .into_iter()
                .map(|node| node.syntax().range().start)
                .collect()
        } else {
            BTreeSet::new()
        };
        ComponentConventions {
            copy,
            shell,
            wrapped_activation_roots,
        }
    }

    pub(super) fn button_and_copy(
        &mut self,
        node: &ast::Node,
        conventions: &ComponentConventions,
        square: bool,
    ) {
        let tag = node.name().map(name).unwrap_or_default();
        if conventions.copy {
            if tag == "text" {
                self.copy(text_layout::text_value(node));
            }
            for &arg in UI_COPY_ARGS {
                self.copy(actual(node, arg));
            }
        }
        let is_wrapped_activation_root = conventions
            .wrapped_activation_roots
            .contains(&node.syntax().range().start);
        if conventions.shell
            && !is_wrapped_activation_root
            && !has_non_root_part(node)
            && ((tag == "button" && raw_button_disallowed(self.source, self.manifest))
                || matches!(tag.as_str(), "row" | "col" | "frame") && click_handler(node))
        {
            self.emit(
                SHELL,
                node.syntax(),
                "use Button, IconButton or a headless controller for this interactive surface",
            );
        }
        if square
            && icon_button(self.source, node, &tag)
            && single_axis_icon_override(self.source, node, &tag)
        {
            self.emit(
                SQUARE,
                node.syntax(),
                "set both w and h on an icon button or inherit both dimensions",
            );
        }
    }
}
