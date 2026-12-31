use super::*;
use fret_core::text::{SemanticTextRun, target::*};
type Key = (Id, usize, usize);
struct LiveRun {
    key: Key,
    token: u64,
    semantic_gen: u64,
    text: String,
    run: Option<SemanticTextRun>,
    local: Rect,
}
#[derive(Default)]
pub(super) struct A11yRunTokenTable {
    next_run_token: u64,
    incarnation: u64,
    published: Option<(u64, u64)>,
    live: Vec<LiveRun>,
    previous: Vec<LiveRun>,
    // Recycle storage only. A run that leaves the window must lose its token.
    spare: Vec<(String, SemanticTextRun)>,
    by_range: HashMap<Key, usize>,
    by_token: HashMap<u64, usize>,
}
impl A11yRunTokenTable {
    pub fn changed_selection(&mut self) {
        self.incarnation = unique()
    }

    pub fn retire(&mut self) {
        self.published = None;
        self.live.clear();
        self.spare.clear();
        self.by_range.clear();
        self.by_token.clear();
        self.incarnation = unique()
    }
    fn resolve(&self, (token, index): (u64, usize)) -> Option<Point> {
        let run = &self.live[*self.by_token.get(&token)?];
        let bytes = run
            .run
            .as_ref()
            .unwrap()
            .lengths
            .get(..index)?
            .iter()
            .map(|v| *v as usize)
            .sum::<usize>();
        Some(Point::new(run.key.0, run.key.1 + bytes))
    }
    fn endpoint(&self, p: Point, affinity: Affinity) -> Option<(u64, usize)> {
        let r = self
            .live
            .iter()
            .filter(|r| r.key.0 == p.block() && (r.key.1..=r.key.2).contains(&p.offset()))
            .min_by_key(|r| match affinity {
                Affinity::Upstream => r.key.2 != p.offset(),
                Affinity::Downstream => r.key.1 != p.offset(),
            })?;
        let mut offset = r.key.1;
        for (i, &n) in r.run.as_ref().unwrap().lengths.iter().enumerate() {
            if offset >= p.offset() {
                return Some((r.token, i));
            }
            offset += n as usize
        }
        Some((r.token, r.run.as_ref().unwrap().lengths.len()))
    }
}
impl RichEditorView {
    pub(super) fn layout_current(&self) -> bool {
        self.flow.prepared == Some((self.state().revision(), self.ime.generation))
    }
    pub(super) fn runs_current(&self) -> bool {
        self.layout_current()
            && self.tokens.published == Some((self.state().revision(), self.ime.generation))
    }
    pub(super) fn publish_runs(&mut self) {
        let endpoints = self
            .selection
            .map(|p| self.ime.display_selection(self.state(), p));
        let t = &mut self.tokens;
        if self.protected {
            return;
        }
        t.published = Some((self.doc.state().revision(), self.ime.generation));
        std::mem::swap(&mut t.live, &mut t.previous);
        let mut line = 0;
        let mut remaining = self.config.projection.max_window_bytes;
        'items: for i in &self.flow.items {
            if i.rect.intersection(self.flow.bounds).is_none() {
                continue;
            }
            let e = &self.shapes.entries[&i.id];
            for (run_index, run) in e.runs.iter().enumerate() {
                let bounds = run.bounds.translated(i.origin);
                let pinned = self.focused
                    && e.mounted()
                    && endpoints.is_some_and(|pair| {
                        pair.iter().any(|p| {
                            p.block() == i.id
                                && (run.bytes.start..=run.bytes.end).contains(&p.offset())
                        })
                    });
                if !pinned
                    && (bounds.y + bounds.height <= self.flow.bounds.y
                        || bounds.y >= self.flow.bounds.y + self.flow.bounds.height)
                {
                    continue;
                }
                if t.live.len() >= self.config.projection.max_runs || run.bytes.len() > remaining {
                    break 'items;
                }
                remaining -= run.bytes.len();
                let key = (
                    i.id,
                    e.text_origin() + run.bytes.start,
                    e.text_origin() + run.bytes.end,
                );
                let mut current = if let Some(&idx) = t.by_range.get(&key)
                    && t.previous[idx].semantic_gen == e.semantic_gen
                {
                    let old = &mut t.previous[idx];
                    LiveRun {
                        key,
                        token: old.token,
                        text: std::mem::take(&mut old.text),
                        semantic_gen: e.semantic_gen,
                        run: old.run.take(),
                        local: old.local,
                    }
                } else {
                    // A fresh shape may only have changed glyph positions. Keep the
                    // token if the very same semantic slice remains exposed.
                    let text = if let Some(w) = &e.code_window {
                        &w.texts[run_index]
                    } else {
                        &e.text[run.bytes.clone()]
                    };
                    let unchanged = t.by_range.get(&key).and_then(|&idx| {
                        let old = &t.previous[idx];
                        let geometry = old.run.as_ref()?;
                        (old.text == text
                            && geometry.direction == run.direction
                            && geometry.hard_break == run.hard_break
                            && geometry.lengths == run.lengths
                            && geometry.word_starts == run.word_starts)
                            .then_some(old.token)
                    });
                    let token = unchanged.unwrap_or_else(|| {
                        if t.previous.iter().any(|r| {
                            r.key.0 == i.id && (r.key == key || r.key.1 < key.2 && key.1 < r.key.2)
                        }) {
                            t.incarnation = unique()
                        }
                        t.next_run_token = t
                            .next_run_token
                            .checked_add(1)
                            .expect("run identities exhausted");
                        t.next_run_token
                    });
                    let (mut buffer, mut geometry) = t.spare.pop().unwrap_or_else(|| {
                        (
                            String::new(),
                            SemanticTextRun {
                                bytes: 0..0,
                                line: 0,
                                bounds: run.bounds,
                                direction: run.direction,
                                lengths: Vec::new(),
                                word_starts: Vec::new(),
                                positions: Vec::new(),
                                widths: Vec::new(),
                                hard_break: false,
                            },
                        )
                    });
                    buffer.clear();
                    buffer.push_str(text);
                    geometry.bytes = key.1..key.2;
                    geometry.direction = run.direction;
                    geometry.lengths.clone_from(&run.lengths);
                    geometry.word_starts.clone_from(&run.word_starts);
                    geometry.positions.clone_from(&run.positions);
                    geometry.widths.clone_from(&run.widths);
                    geometry.hard_break = run.hard_break;
                    LiveRun {
                        key,
                        token,
                        text: buffer,
                        semantic_gen: e.semantic_gen,
                        run: Some(geometry),
                        local: run.bounds,
                    }
                };
                current.run.as_mut().unwrap().bounds = current.local.translated(i.origin);
                current.run.as_mut().unwrap().line = run.line + line;
                t.live.push(current)
            }
            line += e.runs.last().map_or(1, |r| r.line + 1);
        }
        for old in t.previous.drain(..) {
            if let Some(run) = old.run
                && t.spare.len() < self.config.projection.max_runs
            {
                t.spare.push((old.text, run));
            }
        }
        t.by_range.clear();
        t.by_token.clear();
        for (idx, r) in t.live.iter().enumerate() {
            t.by_range.insert(r.key, idx);
            t.by_token.insert(r.token, idx);
        }
        if t.incarnation == 0 {
            t.incarnation = unique()
        }
    }
}
impl TextA11ySource for RichEditorView {
    fn a11y_meta(&self) -> TextA11yProjectionMeta {
        TextA11yProjectionMeta::new(self.stamp(), self.tokens.incarnation, self.flow.bounds)
            .with_windowed(true)
            .with_multiline(true)
            .with_protected(self.protected)
    }
    fn visit_a11y_runs(&self, visit: &mut dyn FnMut(TextA11yRunRef<'_>)) {
        if !self.protected && self.runs_current() {
            for r in &self.tokens.live {
                visit(TextA11yRunRef::new(
                    r.token,
                    &r.text,
                    r.run.as_ref().unwrap(),
                ))
            }
        }
    }
    fn a11y_selection(&self) -> Option<TextA11ySelection> {
        if !self.runs_current() {
            return None;
        }
        let [a, b] = self.ime.display_selection(self.state(), self.selection?);
        let a = self.tokens.endpoint(a, self.nav.anchor_affinity);
        let b = self.tokens.endpoint(b, self.nav.affinity);
        Some(TextA11ySelection::new(a.or(b)?, b.or(a)?))
    }
    fn apply_a11y_action(
        &mut self,
        action: TextA11yAction,
    ) -> Result<TextInputOutcome, TextInputError> {
        use TextInputError::*;
        if self.protected {
            return Err(Protected);
        }
        if action.expected_action_incarnation() != self.tokens.incarnation {
            return Err(StaleSession);
        }
        if self.is_composing() {
            return Err(StaleComposition);
        }
        if !self.runs_current() {
            return Err(PendingLayout);
        }
        match action {
            TextA11yAction::SetSelection { selection, .. } => {
                let [a, b] = [selection.anchor, selection.focus].map(|p| {
                    let mut p = self.tokens.resolve(p).ok_or(StaleContent)?;
                    if self
                        .state()
                        .block_by_id(p.block())
                        .map_err(|_| StaleContent)?
                        .kind()
                        .atomic()
                    {
                        p = Point::new(p.block(), usize::from(p.offset() != 0))
                    }
                    Ok(p)
                });
                let affinity = |(_, index)| {
                    if index == 0 {
                        Affinity::Downstream
                    } else {
                        Affinity::Upstream
                    }
                };
                self.update_selection(
                    a?,
                    b?,
                    RichFlowNavigator {
                        affinity: affinity(selection.focus),
                        anchor_affinity: affinity(selection.anchor),
                        preferred_x: None,
                    },
                )
                .map_err(|_| InvalidBoundary)?
            }
            TextA11yAction::ReplaceSelectedText { text, .. } => {
                self.insert_text(text.as_str()).map_err(|_| Rejected)?
            }
            _ => return Err(Rejected),
        }
        Ok(TextInputOutcome::Applied)
    }
}

use fret_core::semantics::{
    SemanticsActions as Actions, SemanticsFlags as Flags, SemanticsNode, SemanticsRole as Role,
};

/// A visible authoring affordance alongside the flat native text projection.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct CompanionSemanticItem {
    /// Document identity of the owning block.
    pub block_id: Id,
    /// Zero for the block, positive for links and overlay parts.
    pub sub_id: u32,
    /// Parent key within this projection, or the host's companion root.
    pub parent: Option<(Id, u32)>,
    /// Visible portion of the item in viewport coordinates.
    pub bounds: Rect,
    /// Host-mountable accessibility data.
    pub node: SemanticsNode,
}
impl CompanionSemanticItem {
    fn block(block_id: Id, bounds: Rect, role: Role) -> Self {
        Self {
            block_id,
            sub_id: 0,
            parent: None,
            bounds,
            node: SemanticsNode::new(role),
        }
    }
}
fn block_semantics(
    s: &DocState,
    n: &doc::BlockNode,
    header: bool,
    bounds: Rect,
) -> Option<CompanionSemanticItem> {
    let id = n.id();
    let mut item = CompanionSemanticItem::block(id, bounds, Role::Group);
    let node = &mut item.node;
    node.role = match n.kind() {
        Kind::Heading { level } => {
            node.level = Some(*level as usize);
            Role::Heading
        }
        Kind::BulletListItem | Kind::OrderedListItem { .. } => {
            let mut parent = s.parent_of(id).ok()?;
            node.position_in_set = Some(s.sibling_index(id).ok()? + 1);
            node.size_of_set = Some(s.child_count(parent).ok()?);
            let mut level = 1;
            while let ParentId::Block(p) = parent {
                level += 1;
                parent = s.parent_of(p).ok()?;
            }
            node.level = Some(level);
            Role::ListItem
        }
        Kind::TaskListItem { checked } => {
            node.actions |= Actions::ACTIVATE;
            node.flags.set(Flags::CHECKED, *checked);
            Role::CheckBox
        }
        Kind::Toggle { collapsed } => {
            node.actions |= Actions::ACTIVATE | Actions::EXPAND | Actions::COLLAPSE;
            node.flags |= if *collapsed {
                Flags::COLLAPSED
            } else {
                Flags::EXPANDED
            };
            Role::Button
        }
        Kind::TableCell => {
            if header {
                Role::ColumnHeader
            } else {
                Role::Cell
            }
        }
        Kind::CodeBlock { language } => {
            node.properties_mut().role_description = Some("code block".into());
            node.label = (!language.is_empty()).then(|| language.as_str().into());
            Role::Region
        }
        Kind::Quote => {
            node.properties_mut().role_description = Some("blockquote".into());
            Role::Region
        }
        Kind::Callout { tone, .. } => {
            node.properties_mut().role_description = Some("callout".into());
            if matches!(tone.as_str(), "warning" | "danger") {
                Role::Alert
            } else {
                Role::Region
            }
        }
        Kind::Divider => Role::Separator,
        Kind::Paragraph
            if n.inline()?
                .marks()
                .spans()
                .iter()
                .any(|m| matches!(m.mark(), doc::MarkKind::Link(_))) =>
        {
            Role::Group
        }
        _ => return None,
    };
    Some(item)
}
impl RichEditorView {
    /// Publish a parent-first, viewport-only companion window sharing the run count limit.
    pub fn companion_semantics(&self, out: &mut Vec<CompanionSemanticItem>) {
        out.clear();
        if self.protected || !self.runs_current() {
            return;
        }
        let cap = self.config.projection.max_runs;
        if cap == 0 {
            return;
        }
        let bounds = self.flow.bounds;
        if let Some(menu) = &self.authoring.slash
            && !menu.visible().is_empty()
            && self
                .flow
                .caret
                .is_some_and(|r| r.intersection(bounds).is_some())
        {
            let id = menu.trigger_block;
            let mut panel = CompanionSemanticItem::block(id, menu.anchor_rect, Role::Menu);
            panel.sub_id = u32::MAX;
            out.push(panel);
            for (i, index) in menu.visible().take(cap - 1).enumerate() {
                let mut row = CompanionSemanticItem::block(id, menu.row(i), Role::MenuItem);
                row.sub_id = menu.items[index].sub_id;
                row.parent = Some((id, u32::MAX));
                row.node.label = Some(menu.items[index].label.as_str().into());
                row.node
                    .flags
                    .set(Flags::SELECTED, index == menu.highlighted);
                row.node.actions |= Actions::ACTIVATE;
                out.push(row);
            }
        } else if let Some(t) = self.selection_toolbar()
            && let Some([_, p]) = self.selection
        {
            let mut bar = CompanionSemanticItem::block(p.block(), t.anchor_rect, Role::Toolbar);
            bar.sub_id = u32::MAX;
            out.push(bar);
        }
        let s = self.state();
        let mut table_index: Option<usize> = None;
        let mut last_row = None;
        for i in &self.flow.items {
            if out.len() >= cap {
                break;
            }
            let Some(rect) = i.rect.intersection(bounds) else {
                continue;
            };
            if i.replaced_object {
                continue;
            }
            let Ok(n) = s.block_by_id(i.id) else { continue };
            let Some(mut item) = block_semantics(s, n, i.header, rect) else {
                continue;
            };
            if i.id != i.row_id {
                if last_row != Some(i.row_id) {
                    let Ok(ParentId::Block(table)) = s.parent_of(i.row_id) else {
                        continue;
                    };
                    let Ok(Kind::Table { columns }) = s.block_by_id(table).map(|n| n.kind()) else {
                        continue;
                    };
                    let Some(row_rect) = i.row_rect.intersection(bounds) else {
                        continue;
                    };
                    if let Some(idx) = table_index
                        && out[idx].block_id == table
                    {
                        let r = &mut out[idx].bounds;
                        r.height = row_rect.y + row_rect.height - r.y;
                    } else {
                        table_index = Some(out.len());
                        let mut t = CompanionSemanticItem::block(table, row_rect, Role::Table);
                        t.node.size_of_set = s.child_count(ParentId::Block(table)).ok();
                        t.node.properties_mut().column_count = Some(columns.len());
                        out.push(t);
                        if out.len() == cap {
                            break;
                        }
                    }
                    let mut row = CompanionSemanticItem::block(i.row_id, row_rect, Role::Row);
                    row.parent = Some((table, 0));
                    row.node.position_in_set = s.sibling_index(i.row_id).ok().map(|j| j + 1);
                    row.node.size_of_set = s.child_count(ParentId::Block(table)).ok();
                    out.push(row);
                    last_row = Some(i.row_id);
                    if out.len() == cap {
                        break;
                    }
                }
                item.parent = Some((i.row_id, 0));
            }
            let Some(leaf) = self.leaf(*i) else { continue };
            let text = &leaf.entry.text;
            if n.inline().is_some() && !text.is_empty() && item.node.role != Role::Group {
                item.node.label =
                    Some(text[..text.floor_char_boundary(text.len().min(256))].into());
            }
            let mut group = if item.node.role == Role::Group {
                Some(item)
            } else {
                out.push(item);
                None
            };
            let Some(inline) = n.inline() else { continue };
            if i.splice.is_some() {
                continue;
            }
            let mut sub_id = 0;
            for span in inline.marks().spans() {
                if out.len() == cap {
                    break;
                }
                let doc::MarkKind::Link(url) = span.mark() else {
                    continue;
                };
                sub_id += 1;
                let mut first = None;
                leaf.rects(span.range().clone(), |r| {
                    if first.is_none() {
                        first = r.intersection(bounds);
                    }
                });
                let Some(r) = first else { continue };
                if let Some(parent) = group.take() {
                    if cap - out.len() < 2 {
                        break;
                    }
                    out.push(parent);
                }
                let mut link = CompanionSemanticItem::block(i.id, r, Role::Link);
                link.sub_id = sub_id;
                link.parent = Some((i.id, 0));
                link.node.label = text.get(span.range().clone()).map(Into::into);
                link.node.description = Some(url.as_str().into());
                out.push(link);
            }
        }
    }
    /// Route a visible menu item. Link metadata is read-only.
    pub fn apply_companion_sub_action(
        &mut self,
        block_id: Id,
        sub_id: u32,
        action: Actions,
    ) -> Result<bool, DocError> {
        if sub_id == 0 {
            return self.apply_companion_semantic_action(block_id, action);
        }
        if self.protected
            || self.is_composing()
            || !self.runs_current()
            || action != Actions::ACTIVATE
        {
            return Ok(false);
        }
        let Some(menu) = &self.authoring.slash else {
            return Ok(false);
        };
        let Some(index) = menu
            .visible()
            .take(self.config.projection.max_runs.saturating_sub(1))
            .find(|&i| menu.items[i].sub_id == sub_id)
        else {
            return Ok(false);
        };
        if block_id != menu.trigger_block
            || !self
                .flow
                .caret
                .is_some_and(|r| r.intersection(self.flow.bounds).is_some())
        {
            return Ok(false);
        }
        self.authoring.custom = self.select_slash_command(index)?;
        Ok(true)
    }
    /// Apply an advertised task or disclosure action in one undo frame.
    pub fn apply_companion_semantic_action(
        &mut self,
        block_id: Id,
        action: Actions,
    ) -> Result<bool, DocError> {
        if self.protected || self.is_composing() {
            return Ok(false);
        }
        if self.state().visible_row_of(block_id)? == doc::VisibleRowLoc::HiddenInCollapsed {
            return Ok(false);
        }
        let next = match self.state().block_by_id(block_id)?.kind() {
            Kind::TaskListItem { checked } if action == Actions::ACTIVATE => {
                Kind::TaskListItem { checked: !*checked }
            }
            Kind::Toggle { collapsed } => {
                let next = match action {
                    Actions::ACTIVATE => !*collapsed,
                    Actions::EXPAND => false,
                    Actions::COLLAPSE => true,
                    _ => return Ok(false),
                };
                if next == *collapsed {
                    return Ok(false);
                }
                Kind::Toggle { collapsed: next }
            }
            _ => return Ok(false),
        };
        self.apply(Step::ConvertBlock(block_id, next))?;
        Ok(true)
    }
}
