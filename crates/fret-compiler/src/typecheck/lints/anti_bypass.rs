use super::{
    AstNode, BuiltinDirective, Expr, Lints, actual, ast, component_call, dot, key, literal,
    milliseconds, name, named_argument, surfaces, text_layout,
};

const DURATION: &str = "no_raw_duration";
const SHELL: &str = "no_raw_interactive_shell";
const COPY: &str = "no_hardcoded_builtin_copy";
const CONTRAST: &str = "redundant_high_contrast_param";
const SQUARE: &str = "non_square_icon_button";

fn human_copy(text: &str) -> bool {
    let text = text.trim();
    if !text.bytes().any(|c| c.is_ascii_alphabetic()) || text.len() < 2 {
        return false;
    }
    if text.contains(['/', '\\', '_', '@']) {
        return false;
    }
    text.contains(char::is_whitespace)
        || !text.trim_end_matches(['.', ':']).contains(['.', '-', ':'])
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

fn primitive(component: &ast::Component) -> bool {
    component.wraps().is_some()
        || component.name().map(name).is_some_and(|tag| {
            matches!(tag.as_str(), "Button" | "IconButton") || tag.ends_with("Trigger")
        })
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

impl Lints<'_, '_> {
    pub(super) fn raw_duration(&mut self, directive: &ast::DirectiveAttachment) {
        if self.enabled(DURATION)
            && self.manifest.role != crate::PackageRole::Mod
            && matches!(
                directive.builtin(),
                Some(BuiltinDirective::Transition | BuiltinDirective::Animation)
            )
            && let Some(duration) = named_argument(directive, "duration")
            && literal(&duration).is_some()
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

    pub(super) fn component_conventions(&mut self, component: &ast::Component) -> (bool, bool) {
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
        (copy, self.enabled(SHELL) && !primitive(component))
    }

    pub(super) fn button_and_copy(
        &mut self,
        node: &ast::Node,
        copy: bool,
        shell: bool,
        square: bool,
    ) {
        let tag = node.name().map(name).unwrap_or_default();
        if copy {
            if tag == "text" {
                self.copy(text_layout::text_value(node));
            }
            self.copy(actual(node, "a11y_label"));
        }
        if shell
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
            && actual(node, "w").is_some() != actual(node, "h").is_some()
            && icon_button(self.source, node, &tag)
        {
            self.emit(
                SQUARE,
                node.syntax(),
                "set both w and h on an icon button or inherit both dimensions",
            );
        }
    }
}
