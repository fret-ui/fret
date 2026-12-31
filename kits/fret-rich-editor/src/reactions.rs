use super::*;

/// A user gesture eligible for synchronous reactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactionTrigger<'a> {
    /// Literal text just inserted.
    Typed(&'a str),
    /// Enter before its default action.
    Enter,
}
/// Read-only snapshot for a collapsed insertion point.
#[derive(Debug)]
pub struct ReactionContext<'a> {
    state: &'a DocState,
    caret: Point,
    trigger: ReactionTrigger<'a>,
}
impl<'a> ReactionContext<'a> {
    /// Current document.
    pub fn state(&self) -> &DocState {
        self.state
    }
    /// Current leaf.
    pub fn block_id(&self) -> Id {
        self.caret.block()
    }
    /// Collapsed selection.
    pub fn caret(&self) -> Point {
        self.caret
    }
    /// Originating gesture.
    pub fn trigger(&self) -> ReactionTrigger<'a> {
        self.trigger
    }
}
/// A single undo frame returned by a reaction.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct ReactionPlan {
    /// Steps applied in sequence.
    pub steps: Vec<Step>,
    /// Explicit final endpoints. Otherwise map the original selection.
    pub selection: Option<[Point; 2]>,
    inserted_paragraph: Option<(ParentId, usize)>,
}
impl ReactionPlan {
    /// Build a transaction with mapped endpoints.
    pub fn new(steps: Vec<Step>) -> Self {
        Self {
            steps,
            ..Self::default()
        }
    }
    /// Set the final directed selection.
    #[must_use]
    pub fn with_selection(mut self, points: [Point; 2]) -> Self {
        self.selection = Some(points);
        self
    }
}
/// Inspect a gesture without mutating editor or composition state.
pub trait RichReaction {
    /// Return the next atomic transaction, or decline this gesture.
    fn react(&self, ctx: &ReactionContext<'_>) -> Option<ReactionPlan>;
}
/// Opt-in Markdown paragraph shortcuts.
#[derive(Clone, Copy, Debug, Default)]
pub struct MarkdownShortcutReaction;
fn prefix_kind(s: &str) -> Option<Kind> {
    Some(match s.strip_suffix(' ')? {
        "-" | "*" => Kind::BulletListItem,
        "[ ]" => Kind::TaskListItem { checked: false },
        "[x]" | "[X]" => Kind::TaskListItem { checked: true },
        ">" => Kind::Quote,
        h if (1..=6).contains(&h.len()) && h.bytes().all(|b| b == b'#') => Kind::Heading {
            level: h.len() as u8,
        },
        other => {
            let digits = other.strip_suffix('.')?;
            if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let start = digits.parse().ok()?;
            if start == 0 {
                return None;
            }
            Kind::OrderedListItem { start }
        }
    })
}
impl RichReaction for MarkdownShortcutReaction {
    fn react(&self, ctx: &ReactionContext<'_>) -> Option<ReactionPlan> {
        let id = ctx.block_id();
        let n = ctx.state.block_by_id(id).ok()?;
        let end = ctx.caret.offset();
        if *n.kind() != Kind::Paragraph || end == 0 {
            return None;
        }
        match ctx.trigger {
            ReactionTrigger::Typed(" ") if end <= 12 => {}
            ReactionTrigger::Enter
                if end <= 64 && end == n.end() && n.inline()?.marks().spans().is_empty() => {}
            _ => return None,
        }
        let mut bytes = [0; 64];
        let text = match n.inline()?.storage() {
            doc::BlockText::Compact(s) => s.get(..end)?,
            doc::BlockText::Rope(r) => {
                let mut at = 0;
                for chunk in r.chunks_in(0..end).ok()? {
                    bytes[at..at + chunk.len()].copy_from_slice(chunk.as_bytes());
                    at += chunk.len();
                }
                std::str::from_utf8(&bytes[..end]).ok()?
            }
        };
        let kind = match ctx.trigger {
            ReactionTrigger::Typed(" ") => prefix_kind(text)?,
            ReactionTrigger::Enter => {
                if text == "---" {
                    Kind::Divider
                } else {
                    let lang = text.strip_prefix("```")?;
                    if !lang.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'#')
                    }) {
                        return None;
                    }
                    Kind::CodeBlock {
                        language: lang.into(),
                    }
                }
            }
            _ => return None,
        };
        let parent = ctx.state.parent_of(id).ok()?;
        ctx.state.check_conversion(id, &kind, end == n.end()).ok()?;
        let divider = kind == Kind::Divider;
        let mut steps = vec![Step::text(id, 0..end, ""), Step::ConvertBlock(id, kind)];
        if divider {
            let index = ctx.state.sibling_index(id).ok()? + 1;
            steps.push(Step::insert(parent, index, doc::Block::default()));
            let mut plan = ReactionPlan::new(steps);
            plan.inserted_paragraph = Some((parent, index));
            return Some(plan);
        }
        Some(ReactionPlan::new(steps).with_selection([Point::new(id, 0); 2]))
    }
}
impl RichEditorView {
    /// Append a reaction. The first applicable plan wins each iteration.
    pub fn add_reaction(&mut self, reaction: impl RichReaction + 'static) {
        self.reactions.push(Box::new(reaction));
    }
    /// Type committed input. Paste, replay and native preedit never enter this path.
    pub fn type_text(&mut self, text: &str) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        self.whole_document_selected = false;
        if text.is_empty() {
            return Ok(());
        }
        let previous = self.slash_trigger();
        self.insert_text(text)?;
        if previous.is_some() || text.contains('/') {
            self.refresh_slash(previous);
        }
        self.run_reactions(ReactionTrigger::Typed(text))?;
        Ok(())
    }
    pub(super) fn run_reactions(&mut self, trigger: ReactionTrigger<'_>) -> Result<bool, DocError> {
        if self.is_composing() || self.reactions.is_empty() || self.protected {
            return Ok(false);
        }
        let mut handled = false;
        for _ in 0..self.config.max_reaction_iterations {
            let Some([_, caret]) = self.selection.filter(|[a, b]| a == b) else {
                break;
            };
            let ctx = ReactionContext {
                state: self.state(),
                caret,
                trigger,
            };
            let Some(ReactionPlan {
                steps,
                selection,
                inserted_paragraph,
            }) = self.reactions.iter().find_map(|r| r.react(&ctx))
            else {
                break;
            };
            if steps.is_empty() {
                break;
            }
            let promote = steps.iter().any(|step| {
                matches!(step, Step::ConvertBlock(id, Kind::CodeBlock { .. }) if *id == caret.block())
            });
            self.record(steps, |c, before| {
                if let Some([a, b]) = selection {
                    return Ok(Some(DocSelection::Text(a, b)));
                }
                if let Some((parent, index)) = inserted_paragraph {
                    let p = Point::new(
                        c.state()
                            .child(parent, index)
                            .ok_or(DocError::MissingBlock)?,
                        0,
                    );
                    return Ok(Some(DocSelection::Text(p, p)));
                }
                Ok(c.map_selection(before))
            })?;
            if promote {
                self.promote(caret.block());
            }
            handled = true;
        }
        Ok(handled)
    }
}
