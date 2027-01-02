use super::*;
use doc::{Block, MarkKind as Mark, MarkSpan};

/// Operation chosen without transferring keyboard focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommandAction {
    /// Retain the block identity and compatible content.
    Convert(Kind),
    /// Add an empty grid following this block.
    InsertTable {
        /// Number of rows including the header.
        rows: usize,
        /// Cells per row.
        cols: usize,
    },
    /// Insert a horizontal separator.
    InsertDivider,
    /// Hand an identifier back to the host.
    Custom(String),
}
/// A searchable authoring command.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SlashCommandItem {
    /// Stable command identifier.
    pub id: String,
    /// Display name.
    pub label: String,
    /// Additional search terms.
    pub keywords: Vec<String>,
    /// Operation to perform.
    pub action: SlashCommandAction,
    /// Companion identity for this menu instance. Zero outside a menu.
    pub sub_id: u32,
}
impl SlashCommandItem {
    /// Create a command searchable by its identifier and label.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        action: SlashCommandAction,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            keywords: vec![],
            sub_id: 0,
            action,
        }
    }
    /// Add a search alias.
    #[must_use]
    pub fn with_keyword(mut self, keyword: impl Into<String>) -> Self {
        self.keywords.push(keyword.into());
        self
    }
}
fn commands() -> Vec<SlashCommandItem> {
    use SlashCommandAction::*;
    [
        ("paragraph", "Paragraph", "text", Convert(Kind::Paragraph)),
        (
            "h1",
            "Heading 1",
            "title",
            Convert(Kind::Heading { level: 1 }),
        ),
        (
            "h2",
            "Heading 2",
            "subtitle",
            Convert(Kind::Heading { level: 2 }),
        ),
        (
            "h3",
            "Heading 3",
            "section",
            Convert(Kind::Heading { level: 3 }),
        ),
        (
            "bullet",
            "Bulleted list",
            "unordered",
            Convert(Kind::BulletListItem),
        ),
        (
            "ordered",
            "Numbered list",
            "ordered",
            Convert(Kind::OrderedListItem { start: 1 }),
        ),
        (
            "task",
            "Task list",
            "todo",
            Convert(Kind::TaskListItem { checked: false }),
        ),
        (
            "toggle",
            "Toggle",
            "fold",
            Convert(Kind::Toggle { collapsed: false }),
        ),
        ("quote", "Quote", "blockquote", Convert(Kind::Quote)),
        (
            "callout",
            "Callout",
            "note",
            Convert(Kind::Callout {
                tone: "info".into(),
                icon: String::new(),
            }),
        ),
        (
            "code",
            "Code block",
            "source",
            Convert(Kind::CodeBlock {
                language: String::new(),
            }),
        ),
        ("table", "Table", "grid", InsertTable { rows: 3, cols: 3 }),
        ("divider", "Divider", "separator", InsertDivider),
    ]
    .into_iter()
    .map(|(id, label, keyword, action)| {
        SlashCommandItem::new(id, label, action).with_keyword(keyword)
    })
    .collect()
}
/// Current matches and viewport placement of the command menu.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SlashMenuProjection {
    /// Leaf containing the trigger.
    pub trigger_block: Id,
    /// Byte range including the slash.
    pub trigger_range: Range<usize>,
    /// Text following the slash.
    pub query: String,
    /// Popover bounds.
    pub anchor_rect: Rect,
    /// Filtered command list.
    pub items: Vec<SlashCommandItem>,
    /// Keyboard cursor in `items`.
    pub highlighted: usize,
}
impl SlashMenuProjection {
    pub(super) fn visible(&self) -> Range<usize> {
        let count = self
            .items
            .len()
            .min(((self.anchor_rect.height - 2. * CHROME_PAD) / CHROME_ROW).max(0.) as usize);
        let start = (self.highlighted + 1).saturating_sub(count);
        start..start + count
    }
    pub(super) fn row(&self, index: usize) -> Rect {
        let r = self.anchor_rect;
        Rect::new(
            r.x + CHROME_PAD,
            r.y + CHROME_PAD + index as f32 * CHROME_ROW,
            (r.width - 2. * CHROME_PAD).max(0.),
            CHROME_ROW,
        )
    }

    /// Whether a viewport point falls inside the visible command menu popover,
    /// including its inner padding so clicks cannot leak to underlying blocks.
    pub fn contains(&self, point: [f32; 2]) -> bool {
        !self.visible().is_empty() && geometry::contains(self.anchor_rect, point)
    }

    /// Hit-test visible command rows using the same half-open bounds as painting.
    pub fn item_at(&self, point: [f32; 2]) -> Option<usize> {
        self.visible()
            .enumerate()
            .find_map(|(row, index)| geometry::contains(self.row(row), point).then_some(index))
    }
}
/// Coverage of a mark family over the selected inline bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkPresence {
    /// No bytes covered.
    #[default]
    None,
    /// Some bytes covered.
    Partial,
    /// Entire range covered.
    All,
}
/// Selection formatting state and placement.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SelectionToolbarProjection {
    /// Floating card bounds.
    pub anchor_rect: Rect,
    /// Weight coverage.
    pub bold: MarkPresence,
    /// Italic coverage.
    pub italic: MarkPresence,
    /// Underline coverage.
    pub underline: MarkPresence,
    /// Strikethrough coverage.
    pub strike: MarkPresence,
    /// Inline code coverage.
    pub code: MarkPresence,
    /// Link coverage independent of destination.
    pub link: MarkPresence,
    /// Shared destination if all selected links agree.
    pub link_url: Option<String>,
}
impl SelectionToolbarProjection {
    fn edges(&self) -> ([f32; 6], [f32; 6]) {
        let r = self.anchor_rect;
        let left = r.x + CHROME_PAD;
        let inner = (r.width - 2. * CHROME_PAD).max(0.);
        let gap = if inner >= 12. { 1. } else { 0. };
        let avail = (inner - 2. * gap).max(0.);
        let mut starts = [0.; 6];
        let mut ends = [0.; 6];
        let mut shift = 0.;
        for i in 0..6 {
            if matches!(i, 4 | 5) {
                shift += gap;
            }
            starts[i] = (left + shift + i as f32 * avail / 6.).round();
            ends[i] = (left + shift + (i + 1) as f32 * avail / 6.).round();
        }
        (starts, ends)
    }

    pub(super) fn button(&self, index: usize) -> Rect {
        let (starts, ends) = self.edges();
        let r = self.anchor_rect;
        Rect::new(
            starts[index],
            r.y + CHROME_PAD,
            (ends[index] - starts[index]).max(0.),
            (r.height - 2. * CHROME_PAD).max(0.),
        )
    }

    pub(super) fn divider_x(&self, before: usize) -> Option<f32> {
        let (starts, ends) = self.edges();
        let prev = ends[before.checked_sub(1)?];
        (starts[before] > prev).then_some(prev)
    }

    /// Whether a viewport point falls inside the floating toolbar card.
    pub fn contains(&self, point: [f32; 2]) -> bool {
        geometry::contains(self.anchor_rect, point)
    }

    /// Hit-test the six painted buttons in bold, italic, underline, strike, code, link order.
    /// The surrounding card padding and group dividers do not activate a command.
    pub fn button_at(&self, point: [f32; 2]) -> Option<usize> {
        (0..6).find(|&i| geometry::contains(self.button(i), point))
    }
}
/// A grip in the flow gutter.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct DragHandleProjection {
    /// Movable subtree root.
    pub block_id: Id,
    /// Viewport-local hit rectangle.
    pub handle_rect: Rect,
}
impl DragHandleProjection {
    /// Whether a viewport point falls inside the drag handle using half-open bounds.
    pub fn contains(&self, point: [f32; 2]) -> bool {
        geometry::contains(self.handle_rect, point)
    }
}
/// Validated structural insertion gap.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct BlockDropTarget {
    /// Destination owner.
    pub parent: ParentId,
    /// Gap in the displayed document.
    pub index: usize,
    /// Gap after detaching the moving subtree.
    pub post_removal_index: usize,
    /// Viewport-local insertion line.
    pub indicator_rect: Rect,
}
/// Pointer gesture before a structural commit.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct BlockDragProjection {
    /// Stable source identity.
    pub source_block: Id,
    /// Current legal gap, if any.
    pub target: Option<BlockDropTarget>,
}
#[derive(Default)]
pub(super) struct Authoring {
    commands: Option<Vec<SlashCommandItem>>,
    slash_menu_gen: u32,
    pub slash: Option<SlashMenuProjection>,
    pub(super) custom: Option<String>,
    handle: Option<DragHandleProjection>,
    drag: Option<BlockDragProjection>,
    pointer: Option<[f32; 2]>,
    coverage: std::cell::OnceCell<Result<Coverage, DocError>>,
    pub chrome: paint::Chrome,
}
// Structural commands from a cell insert beside the grid, never inside it.
fn flow_owner(s: &DocState, mut id: Id) -> Result<(Id, ParentId), DocError> {
    while matches!(s.block_by_id(id)?.kind(), Kind::TableCell | Kind::TableRow) {
        let ParentId::Block(owner) = s.parent_of(id)? else {
            return Err(DocError::Schema);
        };
        id = owner;
    }
    Ok((id, s.parent_of(id)?))
}
fn place(bounds: Rect, anchor: Rect, w: f32, h: f32, above: bool, rtl: bool) -> Rect {
    let w = w.min(bounds.width.max(0.));
    let h = h.min(bounds.height.max(0.));
    let x = if above {
        anchor.x + (anchor.width - w) * 0.5
    } else if rtl {
        anchor.x + anchor.width - w
    } else {
        anchor.x
    };
    let top = anchor.y - 5. - h;
    let bottom = anchor.y + anchor.height + 5.;
    let y = if above && top >= bounds.y || !above && bottom + h > bounds.y + bounds.height {
        top
    } else {
        bottom
    };
    Rect::new(
        bounds.x.max(x.min(bounds.x + bounds.width - w)),
        bounds.y.max(y.min(bounds.y + bounds.height - h)),
        w,
        h,
    )
}
impl RichEditorView {
    /// Whether keyboard input belongs to the editor.
    pub fn is_focused(&self) -> bool {
        self.focused
    }
    pub(super) fn reset_authoring(&mut self) {
        self.dismiss_slash_menu();
        self.cancel_block_drag();
        self.authoring.handle = None;
        self.authoring.pointer = None;
        self.authoring.coverage.take();
        self.authoring.chrome.clear();
    }
    pub(super) fn selection_changed(&mut self) {
        self.dismiss_slash_menu();
        self.authoring.chrome.clear();
        self.authoring.coverage.take();
    }
    /// Replace the searchable registry, including built-in commands.
    pub fn set_slash_commands(&mut self, items: Vec<SlashCommandItem>) {
        self.authoring.commands = Some(items);
        if self.authoring.slash.is_some() {
            self.refresh_slash(None);
        }
    }
    pub(super) fn slash_trigger(&self) -> Option<(Id, usize)> {
        self.authoring
            .slash
            .as_ref()
            .map(|m| (m.trigger_block, m.trigger_range.start))
    }
    pub(super) fn refresh_slash(&mut self, previous: Option<(Id, usize)>) {
        self.dismiss_slash_menu();
        if !self.focused || self.protected || self.is_composing() {
            return;
        }
        let Some([_, p]) = self.selection.filter(|[a, b]| a == b) else {
            return;
        };
        let s = self.doc.state();
        let Ok(n) = s.block_by_id(p.block()) else {
            return;
        };
        let Some(inline) = n.inline() else { return };
        const SLASH_WINDOW_BYTES: usize = 256;
        let mut scratch = String::new();
        let (window_base, before) = match inline.storage() {
            doc::BlockText::Compact(t) => (0usize, &t[..p.offset()]),
            doc::BlockText::Rope(rope) => {
                let end = p.offset();
                let start = rope.snap_boundary_floor(end.saturating_sub(SLASH_WINDOW_BYTES));
                let Ok(slice) = rope.slice(start..end) else {
                    return;
                };
                if let Some(s) = slice.as_str() {
                    (start, s)
                } else {
                    scratch.reserve(slice.len_bytes());
                    slice.append_to(&mut scratch);
                    (start, scratch.as_str())
                }
            }
        };
        let Some(rel_start) = before.rfind('/') else {
            return;
        };
        let start = window_base + rel_start;
        let query = &before[rel_start + 1..];
        let prev_char = if rel_start > 0 {
            before[..rel_start].chars().next_back()
        } else if window_base > 0 {
            match inline.storage() {
                doc::BlockText::Rope(rope) => rope.char_before(window_base),
                doc::BlockText::Compact(_) => None,
            }
        } else {
            None
        };
        if prev_char.is_some_and(|c| !c.is_whitespace()) || query.contains(char::is_whitespace) {
            return;
        }
        let key = query.to_lowercase();
        let Ok((owner, parent)) = flow_owner(s, p.block()) else {
            return;
        };
        let catalog = self.authoring.commands.get_or_insert_with(commands);
        // Reserve a disjoint range per opening, even if the catalog changes.
        // Filtering and backspace keep the same trigger and catalog offsets.
        let generation = &mut self.authoring.slash_menu_gen;
        if previous != Some((p.block(), start)) {
            let Some(next) = generation
                .checked_add(catalog.len() as u32)
                .filter(|n| *n < 1 << 31)
            else {
                return;
            };
            *generation = next;
        }
        let base = u32::MAX - *generation;
        let items = catalog
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let matches = |v: &str| v.to_lowercase().contains(&key);
                (matches(&item.id)
                    || matches(&item.label)
                    || item.keywords.iter().any(|k| matches(k)))
                    && match &item.action {
                        SlashCommandAction::Custom(_) => true,
                        SlashCommandAction::Convert(k) => {
                            owner == p.block()
                                && !k.atomic()
                                && s.check_conversion(owner, k, matches!(k, Kind::CodeBlock { .. }))
                                    .is_ok()
                        }
                        SlashCommandAction::InsertDivider => {
                            s.check_insertion(parent, &Kind::Divider).is_ok()
                        }
                        SlashCommandAction::InsertTable { .. } => s
                            .check_insertion(
                                parent,
                                &Kind::Table {
                                    columns: vec![String::new()],
                                },
                            )
                            .is_ok(),
                    }
            })
            .map(|(index, item)| SlashCommandItem {
                sub_id: base + index as u32,
                ..item.clone()
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            return;
        }
        self.authoring.slash = Some(SlashMenuProjection {
            trigger_block: p.block(),
            trigger_range: start..p.offset(),
            query: query.into(),
            anchor_rect: Rect::default(),
            items,
            highlighted: 0,
        });
        self.update_authoring_geometry();
        self.paint_rev += 1;
    }
    pub(super) fn update_authoring_geometry(&mut self) {
        let rtl = self.config.direction == fret_core::text::TextDirection::Rtl;
        if let Some(menu) = &mut self.authoring.slash {
            let bounds = self.flow.bounds;
            if let Some(caret) = self.flow.caret.filter(|r| r.intersection(bounds).is_some()) {
                let available =
                    (caret.y - bounds.y).max(bounds.y + bounds.height - caret.y - caret.height);
                let rows = (((available - 5. - 2. * CHROME_PAD) / CHROME_ROW) as usize)
                    .clamp(1, 7)
                    .min(menu.items.len());
                menu.anchor_rect = place(
                    bounds,
                    caret,
                    236.,
                    2. * CHROME_PAD + CHROME_ROW * rows as f32,
                    false,
                    rtl,
                );
            } else {
                menu.anchor_rect = Rect::default();
            }
        }
        if let Some(pos) = self.authoring.pointer {
            if self.authoring.drag.is_some() {
                self.update_block_drag(pos);
            } else {
                self.hover_block_at(pos);
            }
        }
    }
    /// Whether the slash command menu is currently open without cloning its items.
    pub fn is_slash_menu_open(&self) -> bool {
        self.authoring.slash.is_some()
    }
    /// Current command menu. Geometry follows the most recently prepared frame.
    pub fn slash_menu(&self) -> Option<SlashMenuProjection> {
        self.authoring.slash.clone()
    }
    /// Keep the typed trigger and return navigation to the document.
    pub fn dismiss_slash_menu(&mut self) {
        if self.authoring.slash.take().is_some() {
            self.authoring.chrome.clear();
            self.paint_rev += 1;
        }
    }
    /// Remove the trigger and apply the highlighted command as one history frame.
    pub fn execute_slash_command(&mut self) -> Result<Option<String>, DocError> {
        let Some(menu) = &self.authoring.slash else {
            return Ok(None);
        };
        self.select_slash_command(menu.highlighted)
    }
    /// Execute a filtered item by index, returning any host command.
    pub fn select_slash_command(&mut self, index: usize) -> Result<Option<String>, DocError> {
        let menu = self.authoring.slash.as_ref().ok_or(DocError::StalePatch)?;
        let item = menu.items.get(index).ok_or(DocError::InvalidBoundary)?;
        let id = menu.trigger_block;
        let (owner, parent) = flow_owner(self.state(), id)?;
        let index = self.state().sibling_index(owner)? + 1;
        let mut steps = vec![Step::text(id, menu.trigger_range.clone(), "")];
        let mut custom = None;
        let mut promote = false;
        let mut caret = None;
        match &item.action {
            SlashCommandAction::Convert(kind) => {
                promote = matches!(kind, Kind::CodeBlock { .. });
                self.state().check_conversion(id, kind, promote)?;
                if promote {
                    let n = self.state().block_by_id(id)?;
                    let mut text = n.text();
                    text.replace_range(menu.trigger_range.clone(), "");
                    steps[0] = Step::text(id, 0..n.end(), &text);
                    caret = Some(Point::new(id, menu.trigger_range.start));
                }
                steps.push(Step::ConvertBlock(id, kind.clone()));
            }
            SlashCommandAction::InsertTable { rows, cols } => {
                if *rows == 0
                    || *cols == 0
                    || rows.saturating_mul(*cols) > doc::DecodeLimits::default().max_blocks
                {
                    return Err(DocError::Schema);
                }
                steps.push(Step::insert(
                    parent,
                    index,
                    Block::table(vec![vec![""; *cols]; *rows]),
                ));
            }
            SlashCommandAction::InsertDivider => {
                steps.push(Step::insert(parent, index, Block::new(Kind::Divider, "")))
            }
            SlashCommandAction::Custom(name) => custom = Some(name.clone()),
        }
        self.record(steps, |c, before| {
            Ok(match caret {
                Some(p) => {
                    let offset = c
                        .state()
                        .block_by_id(p.block())?
                        .snap_editable_offset(p.offset());
                    let p = Point::new(p.block(), offset);
                    Some(DocSelection::Text(p, p))
                }
                None => c.map_selection(before),
            })
        })?;
        if promote {
            self.promote(id);
        }
        Ok(custom)
    }
    /// Retrieve a custom action dispatched by keyboard navigation.
    pub fn take_slash_command(&mut self) -> Option<String> {
        self.authoring.custom.take()
    }
    /// Consume only menu keys, keeping the editor as the native input owner.
    pub fn slash_menu_key(&mut self, key: RichKey) -> Result<bool, DocError> {
        let Some(menu) = &mut self.authoring.slash else {
            return Ok(false);
        };
        match key {
            RichKey::Up | RichKey::Down => {
                let count = menu.items.len();
                menu.highlighted =
                    (menu.highlighted + if key == RichKey::Up { count - 1 } else { 1 }) % count;
                self.paint_rev += 1;
            }
            RichKey::Enter | RichKey::Tab => {
                self.authoring.custom = self.execute_slash_command()?
            }
            RichKey::Escape => self.dismiss_slash_menu(),
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[derive(Default)]
struct Coverage {
    total: usize,
    bytes: [usize; 8],
    url: Option<String>,
    mixed: bool,
}
impl Coverage {
    fn presence(&self, mark: &Mark) -> MarkPresence {
        match self.bytes[mark.paint_priority() as usize] {
            0 => MarkPresence::None,
            n if n == self.total => MarkPresence::All,
            _ => MarkPresence::Partial,
        }
    }
}
impl RichEditorView {
    // Advance by visible leaves, skipping folded subtrees and synthetic separators.
    fn selected_inline(
        &self,
        mut visit: impl FnMut(Id, Range<usize>, &doc::InlineContent),
    ) -> Result<(), DocError> {
        let Some([mut a, mut b]) = self.selection.filter(|[a, b]| a != b) else {
            return Ok(());
        };
        let s = self.state();
        let native = s.native_text();
        if native.offsets(a)?.0 > native.offsets(b)?.0 {
            std::mem::swap(&mut a, &mut b)
        }
        loop {
            let n = s.block_by_id(a.block())?;
            let last = a.block() == b.block();
            let end = if last { b.offset() } else { n.end() };
            if a.offset() < end
                && let Some(content) = n.inline()
            {
                visit(n.id(), a.offset()..end, content);
            }
            if last {
                break;
            }
            let at = native.offsets(Point::new(n.id(), n.end()))?.0;
            a = native.point_at_utf8(at + 1)?;
        }
        Ok(())
    }
    fn coverage(&self) -> Result<&Coverage, DocError> {
        self.authoring
            .coverage
            .get_or_init(|| self.measure_coverage())
            .as_ref()
            .map_err(|e| *e)
    }
    fn measure_coverage(&self) -> Result<Coverage, DocError> {
        let mut result = Coverage::default();
        self.selected_inline(|_, range, content| {
            result.total += range.len();
            for span in content.marks().spans() {
                let start = range.start.max(span.range().start);
                let end = range.end.min(span.range().end);
                if start >= end {
                    continue;
                }
                result.bytes[span.mark().paint_priority() as usize] += end - start;
                if let Mark::Link(url) = span.mark() {
                    if let Some(first) = &result.url {
                        result.mixed |= first != url;
                    } else {
                        result.url = Some(url.clone());
                    }
                }
            }
        })?;
        Ok(result)
    }
    /// Formatting controls for a public, active inline selection.
    pub fn selection_toolbar(&self) -> Option<SelectionToolbarProjection> {
        let mut toolbar = self.toolbar_marks()?;
        let coverage = self.coverage().ok()?;
        if !coverage.mixed {
            toolbar.link_url.clone_from(&coverage.url);
        }
        Some(toolbar)
    }
    // Paint needs coverage only. Keep owned link destinations out of resident frames.
    pub(super) fn toolbar_marks(&self) -> Option<SelectionToolbarProjection> {
        if !self.focused
            || self.protected
            || self.is_composing()
            || self.authoring.slash.is_some()
            || self.authoring.drag.is_some()
        {
            return None;
        }
        let bounds = self.flow.bounds;
        let first = self
            .flow
            .selection
            .iter()
            .filter_map(|r| r.intersection(bounds))
            .min_by(|a, b| a.y.total_cmp(&b.y))?;
        let coverage = self.coverage().ok()?;
        if coverage.total == 0 {
            return None;
        }
        Some(SelectionToolbarProjection {
            anchor_rect: place(
                bounds,
                first,
                232.,
                CHROME_ROW + 2. * CHROME_PAD,
                true,
                false,
            ),
            bold: coverage.presence(&Mark::Bold),
            italic: coverage.presence(&Mark::Italic),
            underline: coverage.presence(&Mark::Underline),
            strike: coverage.presence(&Mark::Strike),
            code: coverage.presence(&Mark::Code),
            link: coverage.presence(&Mark::Link(String::new())),
            link_url: None,
        })
    }
    /// Toggle one mark family over all selected inline leaves in one undo frame.
    pub fn toggle_mark(&mut self, mark: Mark) -> Result<bool, DocError> {
        if self.is_composing() || self.protected {
            return Ok(false);
        }
        let coverage = self.coverage()?;
        if coverage.total == 0 {
            return Ok(false);
        }
        let remove = coverage.presence(&mark) == MarkPresence::All;
        let mut steps = Vec::new();
        self.selected_inline(|id, range, _| {
            let span = MarkSpan::new(range, mark.clone());
            steps.push(if remove {
                Step::RemoveMark(id, span)
            } else {
                Step::AddMark(id, span)
            });
        })?;
        self.record(steps, |_, before| Ok(before.clone()))?;
        Ok(true)
    }
    fn movable(&self, id: Id) -> bool {
        let s = self.state();
        !self.protected
            && s.block_by_id(id)
                .is_ok_and(|n| !matches!(n.kind(), Kind::TableCell | Kind::TableRow))
            && (s.parent_of(id) != Ok(ParentId::Root)
                || s.child_count(ParentId::Root).is_ok_and(|n| n > 1))
    }
    fn flow_hit(&self, pos: [f32; 2]) -> Option<(Id, Rect)> {
        if !self.layout_current() || !geometry::contains(self.flow.bounds, pos) {
            return None;
        }
        let item = self.flow.items.iter().find(|i| {
            let half = self.config.block_spacing * 0.5;
            pos[1] >= i.row_rect.y - half && pos[1] <= i.row_rect.y + i.row_rect.height + half
        })?;
        if item.id == item.row_id {
            return Some((item.id, item.rect));
        }
        let ParentId::Block(table) = self.state().parent_of(item.row_id).ok()? else {
            return None;
        };
        let mut r = item.row_rect;
        for i in &self.flow.items {
            if i.id != i.row_id && self.state().parent_of(i.row_id) == Ok(ParentId::Block(table)) {
                let bottom = (r.y + r.height).max(i.row_rect.y + i.row_rect.height);
                r.y = r.y.min(i.row_rect.y);
                r.height = bottom - r.y;
            }
        }
        Some((table, r))
    }
    /// Locate the leading grip without stealing a task or disclosure hit target.
    pub fn hover_block_at(&mut self, pos: [f32; 2]) -> Option<DragHandleProjection> {
        self.authoring.pointer = Some(pos);
        if self.authoring.drag.is_some() {
            return None;
        }
        let handle = self
            .flow_hit(pos)
            .filter(|(id, _)| self.movable(*id) && !self.is_composing())
            .and_then(|(block_id, r)| {
                let top = r.y.max(self.flow.bounds.y);
                let bottom = (r.y + r.height).min(self.flow.bounds.y + self.flow.bounds.height);
                let h = (bottom - top).min(24.);
                let x = if self.config.direction == fret_core::text::TextDirection::Rtl {
                    r.x + r.width
                } else {
                    r.x - 12.
                };
                (bottom > top).then_some(DragHandleProjection {
                    block_id,
                    handle_rect: Rect::new(x, top, 12., h),
                })
            });
        if self.authoring.handle != handle {
            self.paint_rev += 1;
            self.authoring.handle = handle;
        }
        handle
    }
    /// Current grip geometry.
    pub fn drag_handle(&self) -> Option<DragHandleProjection> {
        self.authoring.handle
    }
    /// Capture a movable flow subtree, settling any outstanding preedit first.
    pub fn begin_block_drag(&mut self, block_id: Id, pos: [f32; 2]) -> bool {
        if !self.movable(block_id) || self.authoring.drag.is_some() {
            return false;
        }
        self.cancel_composition();
        self.flush_pending_stream();
        if !self.movable(block_id)
            || !self
                .state()
                .visible_subtree_rows(block_id)
                .is_ok_and(|r| !r.is_empty())
        {
            return false;
        }
        self.dismiss_slash_menu();
        self.authoring.chrome.clear();
        self.authoring.handle = None;
        self.authoring.drag = Some(BlockDragProjection {
            source_block: block_id,
            target: None,
        });
        self.paint_rev += 1;
        self.update_block_drag(pos);
        true
    }
    fn drop_target(&self, source: Id, pos: [f32; 2]) -> Option<BlockDropTarget> {
        let (id, r) = self.flow_hit(pos)?;
        let s = self.state();
        let parent = s.parent_of(id).ok()?;
        let after = pos[1] >= r.y + r.height * 0.5;
        let index = s.sibling_index(id).ok()? + usize::from(after);
        let same = s.parent_of(source).ok()? == parent;
        let from = s.sibling_index(source).ok()?;
        let post_removal_index = index - usize::from(same && from < index);
        if same && post_removal_index == from {
            return None;
        }
        s.check_placement(source, parent, s.block_by_id(source).ok()?.kind())
            .ok()?;
        let gap = self.config.block_spacing * 0.5;
        let y = if after {
            let mut bottom = r.y + r.height;
            if s.block_by_id(id).ok()?.kind().container() {
                let rows = s.visible_subtree_rows(id).ok()?;
                for child in self.flow.items.iter().rev() {
                    if let doc::VisibleRowLoc::VirtualRow(row) =
                        s.visible_row_of(child.row_id).ok()?
                        && rows.contains(&(row as usize))
                    {
                        bottom = child.row_rect.y + child.row_rect.height;
                        break;
                    }
                }
            }
            bottom + gap
        } else {
            r.y - gap
        };
        let b = self.flow.bounds;
        let y = (y.min(b.y + b.height - 1.)).max(b.y + 1.);
        let indicator_rect = Rect::new(r.x, (y - 1.).round(), r.width, 2.);
        Some(BlockDropTarget {
            parent,
            index,
            post_removal_index,
            indicator_rect,
        })
    }
    /// Recompute one prospective gap without allocating or editing the document.
    pub fn update_block_drag(&mut self, pos: [f32; 2]) -> Option<BlockDropTarget> {
        let drag = self.authoring.drag?;
        self.authoring.pointer = Some(pos);
        let target = self.drop_target(drag.source_block, pos);
        if drag.target != target {
            self.authoring.drag = Some(BlockDragProjection { target, ..drag });
            self.paint_rev += 1;
        }
        target
    }
    /// Commit a valid drop in one undo frame, or discard a rejected drop.
    pub fn finish_block_drag(&mut self) -> Result<bool, DocError> {
        let drag = self.authoring.drag;
        self.cancel_block_drag();
        let Some(BlockDragProjection {
            source_block,
            target: Some(t),
        }) = drag
        else {
            return Ok(false);
        };
        self.apply(Step::MoveSubtree(
            source_block,
            t.parent,
            t.post_removal_index,
        ))?;
        Ok(true)
    }
    /// Release capture without editing.
    pub fn cancel_block_drag(&mut self) {
        if self.authoring.drag.take().is_some() {
            self.authoring.pointer = None;
            self.authoring.handle = None;
            self.paint_rev += 1;
        }
    }
    /// Current gesture and legal insertion gap.
    pub fn block_drag(&self) -> Option<BlockDragProjection> {
        self.authoring.drag
    }
}

#[test]
fn code_promotion_snaps_before_a_recombined_accent() {
    let d = RichDocument::new(
        doc::DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        vec![Block::default()],
    )
    .unwrap();
    let mut v = RichEditorView::new(d, Default::default(), Default::default());
    v.type_text(" /code").unwrap();
    // Keep the exact trigger range. The byte after 'e' ceases to be a
    // selectable grapheme boundary as soon as the accent is present.
    let trigger = v.authoring.slash.take();
    v.insert_text("\u{301}").unwrap();
    v.authoring.slash = trigger;
    v.execute_slash_command().unwrap();
    let p = v.selection().unwrap()[0];
    assert_eq!(p.offset(), 0);
    assert_eq!(v.mounted(p.block()).unwrap().rope().to_string(), " \u{301}");
    assert!(v.undo().unwrap());
    assert_eq!(
        v.state().block_by_id(p.block()).unwrap().text(),
        " /code\u{301}"
    );
}
