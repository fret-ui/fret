use super::{expr::ArgumentStyle, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchBody {
    Undecided,
    Structural,
    Rules(Owner),
}

impl<'a> Parser<'a> {
    pub(super) fn component(&mut self) {
        self.bump();
        self.type_head();
        self.node(K::CompParams, |p| {
            p.args(K::LParen, K::RParen, true, Self::comp_param)
        });
        self.lines_before_word(&["wraps"]);
        if self.at("wraps") {
            self.node(K::WrapsClause, |p| {
                p.bump();
                p.path_ref();
            });
        }
        self.decl_suffixes();
        while self.attribute_head("max_depth") {
            self.newlines();
            self.component_depth();
            self.decl_suffixes();
        }
        self.lines_before(K::LBrace);
        self.node(K::ComponentBody, |p| p.block(Self::comp_item));
        self.block_end();
    }

    fn comp_param(&mut self) {
        self.node(K::Param, |p| {
            if p.eat(K::Ellipsis) {
                p.symbol(|text| text == "root");
                p.expect_cont(K::Colon);
                p.capability_list("Props");
            } else {
                let mark = p.mark();
                let inout = p.eat_word("inout");
                let optional_inout = if inout && p.kind() == K::Colon {
                    p.finish(mark, K::Name);
                    false
                } else {
                    if inout && p.kind() == K::Bang {
                        p.error(
                            D::UnexpectedToken,
                            "use `inout` instead of `inout!` for a required port",
                        );
                        p.bump();
                    }
                    let optional = inout && p.eat(K::Question);
                    p.decl_value_name(true);
                    optional
                };
                p.expect_cont(K::Colon);
                p.type_expr();
                if optional_inout && p.kind() == K::Eq {
                    p.error(D::DefaultOnRequiredInout, "inout? cannot declare a default");
                }
                p.default_value();
                p.decl_suffixes();
            }
        });
    }

    fn capability_list(&mut self, constructor: &str) {
        self.expect_word(constructor);
        self.node(K::TypeArgs, |p| {
            p.angle_list(|p| {
                if constructor == "Props" && p.peek(1).kind == K::Minus {
                    p.node(K::RootCapability, |p| {
                        p.symbol(type_name);
                        while p.eat(K::Minus) {
                            p.key();
                        }
                    });
                } else {
                    p.symbol(type_name);
                }
            });
        });
    }

    fn comp_item(&mut self) {
        // CompItem: a contextual declaration head followed by a BindableV
        // takes its declaration form. A node can use the same head as a tag.
        let declaration = match self.word() {
            "state" => Some(K::State),
            "computed" => Some(K::Computed),
            "out" => Some(K::Out),
            "event" => Some(K::Event),
            "choreography" => Some(K::Choreo),
            _ => None,
        };
        if let Some(kind) = declaration {
            let name = self.peek(1);
            if name.kind == K::Ident && bindable(self.text(name)) {
                self.node(kind, |p| match kind {
                    K::Event => p.event(),
                    K::Choreo => p.choreo(),
                    _ => p.value_decl(kind, false),
                });
                return;
            }
        }
        self.body_item();
    }

    pub(super) fn body_item(&mut self) {
        match self.word() {
            "let" => self.node(K::Let, Self::let_declaration),
            "if" => self.node(K::IfNode, |p| p.if_branch(false)),
            "match" => {
                self.block_match(MatchBody::Structural);
            }
            "for" => self.node(K::ForNode, Self::for_node),
            "slot" => self.node(K::Slot, Self::slot),
            "provide" => self.node(K::Provide, Self::provide),
            "consume" => self.node(K::Consume, Self::consume),
            word if self.kind() == K::Ident && id(word) => self.node(K::Node, Self::retained_node),
            _ => self.node(K::ErrorNode, |p| {
                p.error(D::UnexpectedToken, "expected a body item");
                p.recover_line();
            }),
        }
    }

    fn scope_head(&self) -> bool {
        self.at("state_scope") && self.scope_name(self.peek(1))
    }

    fn scope_name(&self, token: LexToken) -> bool {
        token.kind == K::Ident && id(self.text(token))
    }

    fn node_header_continues(&self) -> bool {
        let mut tokens = self
            .tokens
            .iter()
            .copied()
            .skip_while(|token| token.kind.is_trivia())
            .filter(|&token| self.visible(token));
        tokens.next().is_some_and(|token| match token.kind {
            K::At | K::LBrace => true,
            K::Ident => match self.text(token) {
                "as" => true,
                "state_scope" => tokens.next().is_some_and(|name| self.scope_name(name)),
                _ => false,
            },
            _ => false,
        })
    }

    pub(super) fn state_scope(&mut self) {
        self.bump();
        self.symbol(id);
    }

    fn retained_node(&mut self) {
        let start = self.peek(0).range.start;
        self.path_ref();
        let tag = &self.source[start as usize..self.previous.max(start) as usize];
        if self.kind() == K::Amp {
            self.reference();
        }
        if self.kind() == K::LParen {
            self.prop_list(matches!(
                tag,
                "text" | "rich_text" | "icon" | "image" | "spacer"
            ));
            if self.kind() == K::Amp {
                let start = self.peek(0).range.start;
                self.node(K::ErrorNode, |p| p.reference());
                self.error_at(
                    D::UnexpectedToken,
                    TextRange::new(start, self.previous.max(start)),
                    "node handle must precede the property list",
                );
            }
        }
        loop {
            if self.kind() == K::Newline && self.node_header_continues() {
                self.newlines();
            }
            if self.kind() == K::At {
                self.suffix(Owner::Node);
            } else if self.at("as") {
                self.node(K::PartSpec, Self::part_spec);
            } else if self.at("state_scope") {
                self.node(K::StateScope, Self::state_scope);
            } else {
                break;
            }
        }
        if self.kind() == K::LBrace {
            self.node(K::NodeBody, |p| {
                let mut seen_child = false;
                p.block(|p| p.node_item(&mut seen_child));
            });
            self.block_end();
        } else {
            self.leaf_end();
        }
    }

    fn prop_list(&mut self, positional_allowed: bool) {
        self.node(K::Actuals, |p| {
            let mut first = true;
            p.args(K::LParen, K::RParen, true, |p| {
                if p.kind() == K::At
                    && p.peek(1).kind == K::Ident
                    && matches!(p.text(p.peek(1)), "scroll_scope" | "flip" | "item_group" | "wire")
                {
                    p.suffix(Owner::Node);
                    first = false;
                    return;
                }
                if p.kind() == K::Ellipsis {
                    p.node(K::RootSpread, |p| {
                        p.bump();
                        p.expect_word("root");
                        if p.kind() == K::Lt {
                            p.node(K::TypeArgs, |p| p.angle_list(|p| {
                                p.node(K::RootCapability, |p| {
                                    p.symbol(type_name);
                                    while p.eat(K::Minus) {
                                        p.key();
                                    }
                                });
                            }));
                        }
                    });
                } else {
                    p.node(K::Actual, |p| {
                        // PropList: a V followed by a binding operator is a
                        // property. Other heads take the positional form.
                        if p.named(BINDINGS) {
                            p.key();
                            p.binding();
                        } else {
                            if !first || !positional_allowed {
                                p.error(D::InvalidPositionalProperty, "positional property requires the first argument of a leaf primitive");
                            }
                            p.expr();
                        }
                    });
                }
                first = false;
            });
        });
    }

    fn part_spec(&mut self) {
        self.bump();
        let exported = self.eat_word("export");
        self.expect_word("part");
        let name = self.key();
        if exported {
            self.no_leading_underscore(name);
        }
        if self.eat_cont(K::Eq) {
            self.key();
        }
        self.part_capabilities();
        self.decl_suffixes();
    }

    fn part_capabilities(&mut self) {
        if self.eat_cont(K::Colon) {
            self.capability_list("Skin");
        }
    }

    fn node_item(&mut self, seen_child: &mut bool) {
        if self.at("match") {
            let start = self.peek(0).range;
            if matches!(self.block_match(MatchBody::Undecided), MatchBody::Rules(_)) {
                if *seen_child {
                    self.error_at(
                        D::UnexpectedToken,
                        start,
                        "node rules must precede structural children",
                    );
                }
            } else {
                *seen_child = true;
            }
            return;
        }
        let owner = Owner::NodeHead;
        if self.kind() == K::At
            || self.scope_head()
            || matches!(
                self.word(),
                "on" | "when" | "override" | "export" | "fill" | "command_context"
            )
        {
            if *seen_child {
                self.error(
                    D::UnexpectedToken,
                    "node head items must precede structural children",
                );
            }
            match self.word() {
                "on" => self.node(K::On, Self::on),
                "when" => self.when_block(Owner::NodeWhen),
                "override" => self.node(K::OverridePart, |p| {
                    p.bump();
                    p.expect_word("part");
                    p.key();
                    p.skin_leaf_body();
                    p.block_end();
                }),
                "export" => self.node_export(),
                "fill" => self.node(K::FillSlot, Self::fill_slot),
                "state_scope" => self.node(K::StateScope, |p| {
                    p.state_scope();
                    p.leaf_end();
                }),
                "command_context" => self.node(K::CommandContext, |p| {
                    p.bump();
                    p.block(Self::context_item);
                    p.block_end();
                }),
                _ => self.standalone_directive(owner),
            }
        } else {
            *seen_child |= !matches!(self.word(), "let" | "provide" | "consume");
            self.body_item();
        }
    }

    fn node_export(&mut self) {
        let mark = self.mark();
        self.bump();
        let (item, group) = if self.eat_word("on") {
            (K::ExportOn, K::ExportOnGroup)
        } else if self.eat_word("slot") {
            (K::ExportSlot, K::ExportSlotGroup)
        } else {
            self.expect_word("part");
            (K::ExportPart, K::ExportPartGroup)
        };
        self.lines_before(K::LBrace);
        if self.kind() == K::LBrace {
            self.args(K::LBrace, K::RBrace, item != K::ExportSlot, |p| {
                p.node(item, |p| p.forwarded_item(item));
            });
            self.block_end();
            self.finish(mark, group);
        } else {
            if item == K::ExportSlot {
                if self.kind() == K::Ident {
                    self.forwarded_item(item);
                } else if !self.reject_export_wildcard() {
                    self.decl_suffixes();
                }
            } else {
                self.forwarded_item(item);
            }
            self.leaf_end();
            self.finish(mark, item);
        }
    }

    fn forwarded_item(&mut self, item: K) {
        if !self.reject_export_wildcard() {
            let name = self.key();
            self.no_leading_underscore(name);
        }
        if self.eat_cont(K::Eq) && !self.reject_export_wildcard() {
            self.key();
        }
        if item == K::ExportPart {
            self.part_capabilities();
        }
        self.decl_suffixes();
    }

    fn reject_export_wildcard(&mut self) -> bool {
        if self.kind() != K::Star {
            return false;
        }
        self.error(
            D::UnexpectedToken,
            "wildcard exports are forbidden; list each name explicitly",
        );
        self.bump();
        true
    }

    fn context_item(&mut self) {
        // ContextItem: `mask :` is a value field, `mask V` is a mask.
        if self.named(&[K::Colon]) {
            self.node(K::ContextEntry, |p| {
                p.key();
                p.expect_cont(K::Colon);
                p.expr();
                p.leaf_end();
            });
        } else {
            self.node(K::ContextMask, |p| {
                p.expect_word("mask");
                p.key();
                p.leaf_end();
            });
        }
    }

    fn fill_slot(&mut self) {
        self.bump();
        self.optional_slot_name();
        if self.kind() == K::LParen {
            let mut style = ArgumentStyle::default();
            self.args(K::LParen, K::RParen, false, |p| {
                p.node(K::FillArg, |p| p.fill_arg(&mut style));
            });
        }
        if self.eat_word("when") {
            self.expr_no_record();
        }
        if self.kind() == K::Arrow {
            self.node(K::SlotDelegation, |p| {
                p.bump();
                p.expect_word("slot");
                p.optional_slot_name();
                p.slot_args();
                p.finish_body();
            });
            return;
        }
        self.finish_body();
    }

    fn fill_arg(&mut self, style: &mut ArgumentStyle) {
        let mark = self.mark();
        let Some(head) = self.ident(local_bind) else {
            return;
        };
        let name = self.text(head);
        let named = name != "_" && self.kind() == K::Colon;
        self.check_fill_style(style, named, head.range);
        if named {
            self.finish(mark, K::SurfaceKey);
            self.expect_cont(K::Colon);
            if name == "relay" && self.eat_word("true") {
                self.error_at(D::UnexpectedToken, head.range, "removed relay argument, use fill inner(args) => slot outer(args) { fallback } instead");
            } else {
                self.binder();
            }
        } else {
            self.finish(mark, K::LocalBind);
        }
    }

    fn check_fill_style(&mut self, style: &mut ArgumentStyle, named: bool, range: TextRange) {
        if matches!(style, ArgumentStyle::Named) && !named
            || matches!(style, ArgumentStyle::Positional) && named
        {
            self.error_at(
                D::UnexpectedToken,
                range,
                "cannot mix named and positional fill arguments",
            );
        }
        *style = if named {
            ArgumentStyle::Named
        } else {
            ArgumentStyle::Positional
        };
    }

    fn optional_slot_name(&mut self) {
        if self.kind() == K::Ident && !self.at("when") && value(self.word()) {
            self.key();
        }
    }

    fn finish_body(&mut self) {
        self.lines_before(K::LBrace);
        if self.kind() == K::LBrace {
            self.body();
            self.block_end();
        } else {
            self.leaf_end();
        }
    }

    fn body(&mut self) {
        self.lines_before(K::LBrace);
        self.node(K::Body, |p| p.block(Self::body_item));
    }

    fn slot(&mut self) {
        self.bump();
        self.optional_slot_name();
        self.slot_args();
        self.decl_suffixes();
        self.finish_body();
    }

    fn slot_args(&mut self) {
        if self.kind() == K::LParen {
            self.node(K::SlotArgs, |p| {
                p.args(K::LParen, K::RParen, false, |p| {
                    p.node(K::SlotHeadArg, Self::slot_head_arg)
                });
            });
        }
    }

    fn slot_head_arg(&mut self) {
        match self.word() {
            "wire" => {
                self.key();
                self.expect_cont(K::Colon);
                self.check_wire_path();
                self.expr();
            }
            "anchor" => {
                self.key();
                self.expect_cont(K::Colon);
                self.expect_word("true");
            }
            "handle" => {
                self.key();
                self.expect_cont(K::Colon);
                self.reference();
            }
            "part" => {
                self.key();
                self.expect_cont(K::Colon);
                self.key();
            }
            _ => {
                self.decl_value_name(true);
                self.expect_cont(K::Colon);
                self.expr();
            }
        }
    }

    fn if_cond(&mut self) {
        self.node(K::IfCond, |p| {
            if p.at("let") {
                p.node(K::IfLet, |p| {
                    p.bump();
                    if p.at("_") {
                        p.error(
                            D::WildcardLetPattern,
                            "if let requires a binding or refutable pattern",
                        );
                    }
                    p.arm_pattern();
                    p.expect_cont(K::Eq);
                    p.expr_no_record();
                });
            } else {
                p.expr_no_record();
            }
        });
    }

    fn if_branch(&mut self, handler: bool) {
        self.bump();
        self.if_cond();
        if handler {
            self.handler();
        } else {
            self.conditional_suffixes(Owner::Conditional);
            self.body();
        }
        self.lines_before_word(&["else"]);
        if self.at("else") {
            let else_kind = if handler { K::ElseHandler } else { K::ElseNode };
            let if_kind = if handler { K::IfHandler } else { K::IfNode };
            self.node(else_kind, |p| {
                p.bump();
                if p.at("if") {
                    p.node(if_kind, |p| p.if_branch(handler));
                } else {
                    if handler {
                        p.handler();
                    } else {
                        p.body();
                    }
                    p.block_end();
                }
            });
        }
        self.block_end();
    }

    // Node bodies admit both kinds of match. Parse the shared prefix once.
    // Empty arms and let bindings are neutral, preserving the original
    // MatchNode tree when no rule-only item occurs.
    pub(super) fn block_match(&mut self, mut kind: MatchBody) -> MatchBody {
        let mark = self.mark();
        self.classified_node(mark, |p| {
            let mut has_undecided_inner = false;
            let mut has_comma = false;
            p.bump();
            p.expr_no_record();
            p.match_suffixes(&mut kind, Owner::Conditional);
            p.block(|p| {
                p.node(K::NodeArm, |p| {
                    p.arm_pattern();
                    p.expect_cont(K::Arrow);
                    p.match_suffixes(&mut kind, Owner::Arm);
                    p.lines_before(K::LBrace);
                    p.node(K::Body, |p| {
                        p.block(|p| p.match_item(&mut kind, &mut has_undecided_inner));
                    });
                    p.block_end();
                });
                has_comma |= p.eat(K::Comma);
            });
            p.block_end();
            // A comma can only disambiguate otherwise neutral arms after
            // all arms have been inspected for structural children.
            if kind == MatchBody::Undecided && has_comma {
                kind = MatchBody::Rules(Owner::NodeWhen);
            }
            if matches!(kind, MatchBody::Rules(_)) {
                if has_undecided_inner {
                    GreenNode::rewrite_kinds(&mut p.children[mark..], |kind| match kind {
                        K::MatchNode => Some(K::SkinMatch),
                        K::NodeArm | K::Body => Some(kind),
                        _ => None,
                    });
                }
                K::SkinMatch
            } else {
                K::MatchNode
            }
        });
        kind
    }

    fn match_suffixes(&mut self, kind: &mut MatchBody, owner: Owner) {
        if !matches!(kind, MatchBody::Rules(_)) {
            self.lines_before(K::At);
            if self.kind() == K::At {
                *kind = MatchBody::Structural;
                self.conditional_suffixes(owner);
            }
        }
    }

    fn match_item(&mut self, kind: &mut MatchBody, has_undecided_inner: &mut bool) {
        if *kind == MatchBody::Undecided {
            if self.named(&[K::Colon]) || self.at("when") || self.kind() == K::At {
                *kind = MatchBody::Rules(Owner::NodeWhen);
            } else if self.at("match") {
                *kind = self.block_match(MatchBody::Undecided);
                *has_undecided_inner |= *kind == MatchBody::Undecided;
                return;
            } else if !self.at("let") {
                *kind = MatchBody::Structural;
            }
        }
        match *kind {
            MatchBody::Rules(owner) => self.skin_leaf_item(owner),
            _ => self.body_item(),
        }
    }

    fn for_node(&mut self) {
        self.bump();
        self.let_pattern();
        if self.eat(K::Comma) {
            self.let_pattern();
        }
        self.expect_word("in");
        let virtual_source = self.kind() == K::At;
        self.node(K::ForSource, |p| {
            if virtual_source {
                p.virtual_source();
            } else {
                p.expr_no_record();
                p.expect_word("key");
                p.expr_no_record();
            }
        });
        let suffix_owner = if !virtual_source && self.loop_depth > 0 {
            Owner::For
        } else {
            Owner::Conditional
        };
        self.conditional_suffixes(suffix_owner);
        self.loop_depth += 1;
        self.body();
        self.loop_depth -= 1;
        self.block_end();
    }

    fn conditional_suffixes(&mut self, owner: Owner) {
        loop {
            self.lines_before(K::At);
            if self.kind() != K::At {
                break;
            }
            self.suffix(owner);
        }
    }

    fn provide(&mut self) {
        self.bump();
        self.name();
        match self.kind() {
            K::Colon | K::BindForward => {
                self.bump();
                self.newlines();
                self.expr();
            }
            K::Bind | K::ColonEq => self.writable_binding(),
            _ => self.missing(D::UnexpectedToken, "expected a context binding"),
        }
        self.leaf_end();
    }

    fn consume(&mut self) {
        self.bump();
        let mark = self.mark();
        if self.eat_word("inout") && (self.kind() == K::ColonColon || self.at("as")) {
            self.name_tail();
            self.finish(mark, K::Name);
        } else {
            self.name();
        }
        self.expect_word("as");
        self.symbol(bindable);
        if self.eat_cont(K::Colon) {
            self.type_expr();
        }
        self.default_value();
        self.leaf_end();
    }

    fn on(&mut self) {
        self.bump();
        self.node(K::EventKey, |p| {
            p.ident(value);
        });
        if self.kind() == K::LParen {
            let mut style = ArgumentStyle::default();
            self.args(K::LParen, K::RParen, false, |p| {
                p.node(K::BindField, |p| {
                    // BindField: a field selector has the form `V : LocalBind`.
                    let named = p.named(&[K::Colon]);
                    if p.argument_style(&mut style, named) {
                        return;
                    }
                    if named {
                        p.key();
                        p.expect_cont(K::Colon);
                    }
                    p.binder();
                });
            });
        }
        self.expect_cont(K::Arrow);
        self.handler_arm_body();
    }

    fn handler_arm_body(&mut self) {
        if self.kind() == K::LBrace {
            self.handler();
            self.block_end();
        } else {
            self.operation();
            self.leaf_end();
        }
    }

    fn handler(&mut self) {
        self.lines_before(K::LBrace);
        self.node(K::Handler, |p| {
            p.block(|p| match p.word() {
                "let" => p.node(K::Let, Self::let_declaration),
                "if" => p.node(K::IfHandler, |p| p.if_branch(true)),
                "match" => p.node(K::MatchHandler, Self::match_handler),
                _ => {
                    p.operation();
                    p.leaf_end();
                }
            })
        });
    }

    fn match_handler(&mut self) {
        self.bump();
        self.expr_no_record();
        self.block(|p| {
            p.node(K::HandlerArm, |p| {
                p.arm_pattern();
                p.expect_cont(K::Arrow);
                p.handler_arm_body();
            });
        });
        self.block_end();
    }

    fn operation(&mut self) {
        if self.at("emit") {
            self.emit();
        } else if self.at("set") {
            self.node(K::SetOp, |p| {
                p.bump();
                p.writable();
                p.expect_cont(K::Eq);
                p.expr();
            });
        } else {
            self.missing(D::UnexpectedToken, "expected set or emit operation");
        }
    }

    fn emit(&mut self) {
        self.node(K::EmitOp, |p| {
            p.expect_word("emit");
            p.emit_tail();
        });
    }

    pub(super) fn emit_tail(&mut self) {
        if self.eat_word("write_intent") {
            self.delimited(K::LParen, K::RParen, |p| {
                p.node(K::ChannelTarget, |p| {
                    p.writable();
                    while p.eat_cont(K::Coalesce) {
                        p.writable();
                    }
                });
                p.expect(K::Comma);
                p.expr();
            });
        } else {
            self.name();
            self.arguments();
        }
    }
}
