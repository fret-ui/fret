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
    pub(super) fn runs_current(&self) -> bool {
        self.tokens.published == Some((self.state().revision(), self.ime.generation))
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
                    LiveRun {
                        key,
                        token,
                        text: text.into(),
                        semantic_gen: e.semantic_gen,
                        run: Some(SemanticTextRun {
                            bytes: key.1..key.2,
                            line: run.line,
                            bounds: run.bounds,
                            direction: run.direction,
                            lengths: run.lengths.clone(),
                            word_starts: run.word_starts.clone(),
                            positions: run.positions.clone(),
                            widths: run.widths.clone(),
                            hard_break: run.hard_break,
                        }),
                        local: run.bounds,
                    }
                };
                current.run.as_mut().unwrap().bounds = current.local.translated(i.origin);
                current.run.as_mut().unwrap().line = run.line + line;
                t.live.push(current)
            }
            line += e.runs.last().map_or(1, |r| r.line + 1);
        }
        t.previous.clear();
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
