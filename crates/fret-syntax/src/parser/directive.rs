use super::*;
use std::collections::HashSet;

macro_rules! builtins {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// The closed set of `@fret(1)` directives.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum BuiltinDirective {
            $(
                #[doc = concat!("Matches `@", $name, "` in source.")]
                $variant
            ),+
        }

        impl BuiltinDirective {
            /// All recognized directives in declaration order.
            pub const ALL: [Self; 23] = [$(Self::$variant),+];

            /// Returns the source spelling without the leading `@`.
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            /// Looks up a case-sensitive directive name without its `@` prefix.
            pub fn from_name(name: &str) -> Option<Self> {
                Some(match name {
                    $($name => Self::$variant,)+
                    _ => return None,
                })
            }
        }
    };
}

builtins!(
    Virtual => "virtual",
    Container => "container",
    ScrollScope => "scroll_scope",
    PortalHost => "portal_host",
    Portal => "portal",
    AnchorTo => "anchor_to",
    AttachTo => "attach_to",
    VisualFrom => "visual_from",
    Theme => "theme",
    Transition => "transition",
    Animation => "animation",
    Flip => "flip",
    Focus => "focus",
    InputSeat => "input_seat",
    Material => "material",
    Shortcut => "shortcut",
    Bounded => "bounded",
    Deprecated => "deprecated",
    Story => "story",
    MaxDepth => "max_depth",
    ItemGroup => "item_group",
    Wire => "wire",
    StateScope => "state_scope",
);

const VIRTUAL_OPTIONS: &[&str] = &[
    "extent",
    "row_extent",
    "col_extent",
    "capacity",
    "overscan",
    "rows",
    "cols",
    "frozen_rows",
    "frozen_cols",
    "when",
];
const DEPRECATED_FIELDS: &[&str] = &["note", "since", "replace_with"];

struct Signature {
    positional: std::ops::RangeInclusive<usize>,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

impl BuiltinDirective {
    fn signature(self) -> Signature {
        use BuiltinDirective::*;
        let (positional, required, optional): (_, &[_], &[_]) = match self {
            Virtual => (1..=1, &[], VIRTUAL_OPTIONS),
            Container => (0..=0, &["axis"], &[]),
            ScrollScope | ItemGroup => (0..=0, &[], &[]),
            Wire | StateScope => (1..=1, &[], &[]),
            PortalHost => (0..=0, &["space", "clip", "modal"], &[]),
            Portal => (0..=0, &["to"], &[]),
            AnchorTo => (
                1..=1,
                &[],
                &[
                    "placement",
                    "collision",
                    "behind",
                    "offscreen",
                    "gap",
                    "cross_offset",
                    "margin",
                    "size",
                    "fallback",
                    "limit_shift",
                    "hide_when_clipped",
                ],
            ),
            AttachTo => (1..=1, &[], &["route"]),
            VisualFrom => (2..=usize::MAX, &[], &[]),
            Theme => (0..=0, &[], &["apply", "patch"]),
            Transition => (0..=0, &["prop", "duration"], &["curve"]),
            Flip => (0..=0, &["duration"], &["curve", "mode", "key"]),
            Animation => (
                0..=0,
                &["frames", "duration", "track"],
                &[
                    "curve",
                    "delay",
                    "restart",
                    "iterations",
                    "direction",
                    "fill",
                    "phase",
                    "reduced_motion",
                ],
            ),
            Focus => (
                0..=0,
                &[],
                &[
                    "up",
                    "down",
                    "left",
                    "right",
                    "unavailable",
                    "scope",
                    "remember",
                    "request",
                ],
            ),
            InputSeat | Story => (1..=1, &[], &[]),
            Material => (1..=1, &[], &["params"]),
            Shortcut => (2..=2, &[], &["route", "allow_in_text_input"]),
            Bounded => (0..=0, &["max"], &[]),
            Deprecated => (0..=0, &["note"], &["since", "replace_with"]),
            MaxDepth => (1..=1, &[], &[]),
        };
        Signature {
            positional,
            required,
            optional,
        }
    }

    fn allows(self, owner: Owner, standalone: bool) -> bool {
        use BuiltinDirective::*;
        let node = matches!(owner, Owner::Node | Owner::NodeHead);
        let skin = matches!(
            owner,
            Owner::Skin | Owner::Mod | Owner::Style | Owner::NodeWhen
        );
        match self {
            Virtual | MaxDepth => false,
            Container | ScrollScope | PortalHost | Portal | AnchorTo | AttachTo | VisualFrom
            | Theme | Focus | InputSeat | ItemGroup | Wire | StateScope => node,
            Transition | Animation | Material => node || skin,
            Flip => node && !standalone,
            Shortcut => owner == Owner::Keymap && standalone,
            Bounded => owner == Owner::For && !standalone,
            Story => owner == Owner::Module && standalone,
            Deprecated => {
                matches!(
                    owner,
                    Owner::Declaration
                        | Owner::Theme
                        | Owner::Template
                        | Owner::Param
                        | Owner::Extern
                        | Owner::State
                        | Owner::Action
                        | Owner::Slot
                        | Owner::Keyframes
                        | Owner::Keymap
                ) && (!standalone || owner == Owner::Declaration)
            }
        }
    }
}

impl Parser<'_> {
    pub(super) fn check_wire_path(&mut self) {
        let controller = self.peek(2);
        let role = self.peek(4);
        if self.kind() != K::Ident
            || self.peek(1).kind != K::ColonColon
            || controller.kind != K::Ident
            || !type_name(self.text(controller))
            || self.peek(3).kind != K::ColonColon
            || role.kind != K::Ident
            || !type_name(self.text(role))
            || !matches!(self.peek(5).kind, K::Comma | K::RParen)
        {
            self.error(
                D::InvalidDirectiveArguments,
                "expected namespace::Controller::Role",
            );
        }
    }

    pub(super) fn component_depth(&mut self) {
        self.node(K::MaxDepth, |p| {
            p.directive_name();
            p.delimited(K::LParen, K::RParen, |p| {
                let limit = p.peek(0);
                if limit.kind == K::NumCandidate {
                    p.bump();
                }
                if limit.kind != K::NumCandidate
                    || !p
                        .text(limit)
                        .parse::<u8>()
                        .is_ok_and(|value| (1..=8).contains(&value))
                {
                    p.error_at(
                        D::InvalidDirectiveArguments,
                        limit.range,
                        "@max_depth requires an integer literal from 1 through 8",
                    );
                }
                if p.eat(K::Comma) && p.kind() != K::RParen {
                    p.expect_word("remaining");
                    p.expect_word("as");
                    p.node(K::Name, |p| {
                        p.ident(bindable);
                    });
                    p.eat(K::Comma);
                }
            });
        });
    }

    pub(super) fn decl_suffixes(&mut self) {
        while self.deprecated_head() {
            self.newlines();
            self.deprecation();
        }
    }

    fn deprecated_head(&self) -> bool {
        self.attribute_head("deprecated")
    }

    pub(super) fn attribute_head(&self, name: &str) -> bool {
        if self.exhausted() {
            return false;
        }
        let mut tokens = self.tokens.iter().copied();
        tokens
            .find(|token| !token.kind.is_trivia())
            .is_some_and(|token| token.kind == K::At)
            && tokens
                .find(|&token| self.visible(token))
                .is_some_and(|token| token.kind == K::Ident && self.text(token) == name)
    }

    fn deprecation(&mut self) {
        self.node(K::DeclSuffix, |p| {
            p.expect(K::At);
            p.key();
            p.node(K::DirectivePayload, |p| {
                let mut fields = HashSet::new();
                p.args(K::LParen, K::RParen, false, |p| {
                    p.node(K::DeprecatedField, |p| {
                        if let Some(field) = p.key() {
                            let name = p.text(field);
                            if !DEPRECATED_FIELDS.contains(&name) || !fields.insert(name) {
                                p.error_at(
                                    D::InvalidDirectiveArguments,
                                    field.range,
                                    "invalid or duplicate deprecation field",
                                );
                            }
                        }
                        p.expect_cont(K::Colon);
                        p.string();
                    });
                });
                if !fields.contains("note") {
                    p.error(D::InvalidDirectiveArguments, "@deprecated requires a note");
                }
            });
        });
    }

    /// Recover an unprefixed declaration and suggest the directive spelling.
    pub(super) fn reject_bare_state_scope(&mut self) {
        self.error(
            D::UnexpectedToken,
            "replace state_scope name with @state_scope(name)",
        );
        self.bump();
        self.symbol(id);
    }
    fn scope_directive(&mut self, owner: Owner, standalone: bool) -> bool {
        if !self.attribute_head("state_scope") {
            return false;
        }
        self.node(K::StateScope, |p| {
            if !BuiltinDirective::StateScope.allows(owner, standalone) && owner != Owner::Mod {
                p.error(
                    D::ForbiddenSkinDirective,
                    "@state_scope(name) requires a node",
                );
            }
            p.bump();
            p.bump();
            p.delimited(K::LParen, K::RParen, |p| {
                p.newlines();
                p.symbol(id);
                p.newlines();
            });
            if standalone {
                p.leaf_end();
            }
        });
        true
    }
    pub(super) fn suffix(&mut self, owner: Owner) {
        if self.scope_directive(owner, false) {
            return;
        }
        self.directive_attachment(owner, false);
    }

    pub(super) fn standalone_directive(&mut self, owner: Owner) {
        if self.scope_directive(owner, true) {
            return;
        }
        self.node(K::Directive, |p| {
            p.directive_attachment(owner, true);
            p.leaf_end();
        });
    }

    pub(super) fn directive_fragment(&mut self, owner: Owner, standalone: bool) {
        if self.attribute_head("max_depth") && owner == Owner::Template && !standalone {
            self.newlines();
            self.component_depth();
        } else if self.deprecated_head() {
            self.newlines();
            self.deprecation();
            if !BuiltinDirective::Deprecated.allows(owner, standalone) {
                self.error(
                    D::InvalidDirectiveTarget,
                    "@deprecated requires a contract declaration",
                );
            }
            if standalone {
                self.leaf_end();
            }
        } else if owner == Owner::VirtualFor && !standalone {
            self.virtual_source();
        } else if standalone {
            self.standalone_directive(owner);
        } else {
            self.suffix(owner);
        }
    }

    fn directive_name(&mut self) -> (LexToken, Option<BuiltinDirective>) {
        self.expect(K::At);
        let token = self.peek(0);
        let kind = if token.kind == K::Ident {
            BuiltinDirective::from_name(self.text(token))
        } else {
            None
        };
        self.key();
        if kind.is_none() {
            self.error_at(
                D::InvalidDirective,
                token.range,
                "unknown built-in directive",
            );
        }
        (token, kind)
    }

    fn directive_attachment(&mut self, owner: Owner, standalone: bool) {
        self.node(K::DirectiveAttachment, |p| {
            let (name, kind) = p.directive_name();
            if let Some(kind) = kind
                && !kind.allows(owner, standalone)
            {
                let code = if matches!(
                    owner,
                    Owner::Skin | Owner::Mod | Owner::Style | Owner::NodeWhen
                ) {
                    D::ForbiddenSkinDirective
                } else {
                    D::InvalidDirectiveTarget
                };
                p.error_at(
                    code,
                    name.range,
                    "directive is not permitted on this attachment target",
                );
            }
            // @virtual and @deprecated have their own field grammars at
            // their legal sites. Elsewhere we still recover typed Arg nodes.
            p.node(K::DirectivePayload, |p| {
                if !matches!(
                    kind,
                    Some(BuiltinDirective::ScrollScope | BuiltinDirective::ItemGroup)
                ) || p.kind() == K::LParen
                {
                    p.directive_arguments(kind, name.range);
                }
            });
        });
    }

    fn directive_arguments(&mut self, kind: Option<BuiltinDirective>, range: TextRange) {
        let signature = kind.map(BuiltinDirective::signature);
        let mut fields = HashSet::new();
        let mut positional = 0;
        self.args(K::LParen, K::RParen, true, |p| {
            let field = match kind {
                Some(BuiltinDirective::Theme) if p.at("patch") && p.named(&[K::Colon]) => {
                    let mut field = None;
                    p.node(K::Arg, |p| {
                        field = p.key();
                        p.expect_cont(K::Colon);
                        if p.kind() == K::LBrace {
                            p.theme_patch();
                        } else {
                            p.error(
                                D::InvalidDirectiveArguments,
                                "patch requires an inline token map",
                            );
                            p.expr();
                        }
                    });
                    field
                }
                Some(BuiltinDirective::Wire) => {
                    // Keep the normal Arg/NameExpr shape and consume malformed
                    // expressions as a unit instead of synthesizing each segment.
                    p.check_wire_path();
                    p.arg()
                }
                _ => p.arg(),
            };
            if let Some(field) = field {
                let name = p.text(field);
                if signature.as_ref().is_some_and(|signature| {
                    !signature.required.contains(&name) && !signature.optional.contains(&name)
                        || !fields.insert(name)
                }) {
                    p.error_at(
                        D::InvalidDirectiveArguments,
                        field.range,
                        "invalid or duplicate directive argument",
                    );
                }
            } else {
                positional += 1;
                if !fields.is_empty() {
                    p.error(
                        D::InvalidDirectiveArguments,
                        "positional directive arguments must precede named arguments",
                    );
                }
            }
        });
        if let Some(signature) = signature {
            if kind == Some(BuiltinDirective::Theme) && fields.is_empty() {
                self.error_at(
                    D::InvalidDirectiveArguments,
                    range,
                    "@theme requires apply or patch",
                );
            }
            if !signature.positional.contains(&positional) {
                self.error_at(
                    D::InvalidDirectiveArguments,
                    range,
                    "wrong number of positional directive arguments",
                );
            }
            for required in signature.required {
                if !fields.contains(required) {
                    self.error_at(
                        D::InvalidDirectiveArguments,
                        range,
                        &format!("missing directive field {required}"),
                    );
                }
            }
        }
    }

    fn theme_patch(&mut self) {
        self.node(K::ThemePatch, |p| {
            p.args(K::LBrace, K::RBrace, true, |p| {
                p.node(K::ThemePatchEntry, |p| {
                    let dollar = p.eat(K::Dollar);
                    if dollar {
                        p.require_adjacency("expected a token path immediately after '$'");
                    }
                    if dollar || p.peek(1).kind == K::ColonColon {
                        p.path();
                    } else {
                        p.node(K::TokenPath, |p| {
                            p.token_key();
                            p.token_path_suffixes();
                        });
                    }
                    p.lines_before(K::LBrace);
                    if p.kind() == K::LBrace {
                        p.theme_patch();
                    } else {
                        p.expect_cont(K::Colon);
                        p.expr();
                    }
                });
            });
        });
    }

    pub(super) fn virtual_source(&mut self) {
        self.node(K::DirectiveAttachment, |p| {
            let (name, kind) = p.directive_name();
            if kind.is_some_and(|kind| kind != BuiltinDirective::Virtual) {
                p.error_at(
                    D::InvalidDirectiveTarget,
                    name.range,
                    "for source expects @virtual",
                );
            }
            p.node(K::DirectivePayload, |p| {
                let mut fields = HashSet::new();
                p.delimited(K::LParen, K::RParen, |p| {
                    p.expr();
                    if p.eat(K::Comma) {
                        p.list(K::RParen, false, |p| {
                            p.node(K::VirtualOpt, |p| {
                                if let Some(field) = p.key() {
                                    let name = p.text(field);
                                    if !VIRTUAL_OPTIONS.contains(&name) || !fields.insert(name) {
                                        p.error_at(
                                            D::InvalidDirectiveArguments,
                                            field.range,
                                            "invalid or duplicate @virtual option",
                                        );
                                    }
                                }
                                p.expect_cont(K::Colon);
                                p.expr();
                            });
                        });
                    }
                });
            });
        });
    }
}
