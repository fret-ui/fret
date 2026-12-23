//! Platform-independent ACP document, lock protocol, and composition state.

use std::{collections::VecDeque, ops::Range};

use super::{PhysicalRect, Win32ImeEvent};

/// Access requested by a text service for the duration of its callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockAccess {
    Read,
    ReadWrite,
}

/// Outcome of the first phase of a document lock request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockRequest {
    Granted,
    Deferred,
    SynchronousDenied,
    Inactive,
}

/// Text store failures independent of the COM ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    NoLock,
    InvalidPosition,
    InvalidText,
}

/// UTF-16 offsets of a replacement before and after it was applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextChange {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
}

impl TextChange {
    fn then(self, next: Self) -> Self {
        Self {
            start: self.start.min(next.start),
            old_end: self.old_end + next.old_end.saturating_sub(self.new_end),
            new_end: self.new_end.saturating_sub(next.old_end) + next.new_end,
        }
    }

    fn include(self, range: &Range<usize>) -> Self {
        Self {
            start: self.start.min(range.start),
            old_end: self.old_end + range.end.saturating_sub(self.new_end),
            new_end: self.new_end.max(range.end),
        }
    }

    fn rebase(self, range: &Range<usize>) -> Range<usize> {
        let start = if range.start > self.old_end {
            range.start - self.old_end + self.new_end
        } else {
            range.start.min(self.start)
        };
        let end = if range.end < self.start {
            range.end
        } else {
            range.end.saturating_sub(self.old_end) + self.new_end
        };
        start..end
    }
}

/// Deltas published by the editor for the text service's advice sink.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SnapshotChanges {
    pub text: Option<TextChange>,
    pub selection: bool,
}

#[derive(Debug)]
struct Composition {
    range: Range<usize>,
    shown: Option<Range<usize>>,
    dirty: bool,
}

/// A TSF layout query in client pixels or UTF-16 document offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutQuery {
    Range([usize; 2]),
    Point { client: [i32; 2], nearest: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measurement {
    Bounds(PhysicalRect, bool),
    Index(Option<usize>),
}

/// A single editor's text store. Offsets and selections use UTF-16 code units.
///
/// The caller releases its state borrow after a lock grant and completes the
/// grant after the text service returns. Editor publications happen between grants.
#[derive(Debug, Default)]
pub struct TextStore {
    enabled: bool,
    // The host supplies its own Unicode segmenter, so the ACP layer and editor
    // agree even when Unicode versions change.
    graphemes: Option<fn(&str, [usize; 2]) -> bool>,
    active_lock: Option<LockAccess>,
    pending_lock: Option<LockAccess>,
    text: Vec<u16>,
    committed: Vec<u16>,
    selection: [usize; 2],
    committed_selection: [usize; 2],
    change: Option<TextChange>,
    composition: Option<Composition>,
    area: Option<PhysicalRect>,
    layout_requested: bool,
    geometry: Vec<(LayoutQuery, Option<Measurement>)>,
    events: VecDeque<Win32ImeEvent>,
}

impl TextStore {
    pub fn set_grapheme_validator(&mut self, validate: fn(&str, [usize; 2]) -> bool) {
        self.graphemes = Some(validate);
    }

    fn valid_edit(&self, selection: [usize; 2]) -> bool {
        valid_selection(&self.text, selection)
            && self.graphemes.is_none_or(|validate| {
                String::from_utf16(&self.text).is_ok_and(|draft| validate(&draft, selection))
            })
    }

    pub fn enable(&mut self) {
        if !self.enabled {
            self.enabled = true;
            self.events.push_back(Win32ImeEvent::Enabled);
        }
    }

    pub fn disable(&mut self) {
        *self = Self {
            graphemes: self.graphemes,
            ..Self::default()
        };
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn request_lock(
        &mut self,
        access: LockAccess,
        synchronous: bool,
        host_busy: bool,
    ) -> LockRequest {
        if !self.enabled {
            return LockRequest::Inactive;
        }
        if self.active_lock.is_none() && self.pending_lock.is_none() && !host_busy {
            self.active_lock = Some(access);
            return LockRequest::Granted;
        }
        if synchronous {
            return LockRequest::SynchronousDenied;
        }
        if self.pending_lock != Some(LockAccess::ReadWrite) {
            self.pending_lock = Some(access);
        }
        LockRequest::Deferred
    }

    pub fn take_deferred_lock(&mut self, host_busy: bool) -> Option<LockAccess> {
        if self.active_lock.is_some() || host_busy {
            return None;
        }
        let access = self.pending_lock.take()?;
        self.active_lock = Some(access);
        Some(access)
    }

    pub fn cancel_deferred_lock(&mut self) {
        self.pending_lock = None;
    }

    pub fn finish_lock(&mut self) {
        if self.active_lock.take().is_some() {
            self.settle();
        }
    }

    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    #[cfg(any(test, target_os = "windows"))]
    pub(crate) fn event_count(&self) -> usize {
        self.events.len()
    }

    #[cfg(any(test, target_os = "windows"))]
    pub(crate) fn mark_consumed_key(&mut self, first: usize) {
        if let Some(event) = self.events.iter_mut().skip(first).rfind(|event| {
            matches!(
                event,
                Win32ImeEvent::Commit(_)
                    | Win32ImeEvent::ReplaceRange { .. }
                    | Win32ImeEvent::Cancel
            )
        }) {
            let terminal = std::mem::replace(event, Win32ImeEvent::Cancel);
            *event = Win32ImeEvent::ConsumedKey(Box::new(terminal));
        }
    }

    pub fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        self.events.pop_front()
    }

    pub fn publish(&mut self, text: &str, selection: [usize; 2]) -> Option<SnapshotChanges> {
        if self.active_lock.is_some() || self.composition.is_some() || self.change.is_some() {
            return None;
        }
        if self
            .graphemes
            .is_some_and(|validate| !validate(text, selection))
        {
            return None;
        }
        let same_text = self.text.iter().copied().eq(text.encode_utf16());
        let change = if same_text {
            if !valid_selection(&self.text, selection) {
                return None;
            }
            None
        } else {
            let replacement: Vec<_> = text.encode_utf16().collect();
            if replacement.len() > i32::MAX as usize || !valid_selection(&replacement, selection) {
                return None;
            }
            let change = changed_text(&self.text, &replacement);
            self.text = replacement;
            self.committed.clone_from(&self.text);
            Some(change)
        };
        let selection_changed = self.selection != selection;
        if selection_changed || change.is_some() {
            self.invalidate_document_layout();
        }
        self.selection = selection;
        self.committed_selection = selection;
        Some(SnapshotChanges {
            text: change,
            selection: selection_changed,
        })
    }

    pub fn text(&self) -> Result<&[u16], StoreError> {
        self.active_lock.ok_or(StoreError::NoLock)?;
        Ok(&self.text)
    }

    pub fn selection(&self) -> Result<[usize; 2], StoreError> {
        self.text()?;
        Ok(self.selection)
    }

    pub fn set_selection(&mut self, selection: [usize; 2]) -> Result<(), StoreError> {
        self.require_write()?;
        if !self.valid_edit(selection) {
            return Err(StoreError::InvalidPosition);
        }
        self.update_selection(selection);
        Ok(())
    }

    pub fn query_insert(&self, range: Range<usize>, len: usize) -> Result<(), StoreError> {
        if range.start > range.end || !self.valid_edit([range.start, range.end]) {
            return Err(StoreError::InvalidPosition);
        }
        let remaining = i32::MAX as usize - (self.text.len() - range.len());
        if len > remaining {
            return Err(StoreError::InvalidPosition);
        }
        Ok(())
    }

    pub fn replace(
        &mut self,
        range: Range<usize>,
        replacement: &[u16],
    ) -> Result<TextChange, StoreError> {
        self.require_write()?;
        self.query_insert(range.clone(), replacement.len())?;
        if char::decode_utf16(replacement.iter().copied()).any(|unit| unit.is_err()) {
            return Err(StoreError::InvalidText);
        }
        let change = TextChange {
            start: range.start,
            old_end: range.end,
            new_end: range.start + replacement.len(),
        };
        if self.text[range.clone()] != *replacement {
            // The splice itself can join clusters (e.g. inserting a ZWJ). Reject
            // an impossible resulting caret before recording any change.
            if let Some(validate) = self.graphemes {
                let mut candidate = self.text.clone();
                candidate.splice(range.clone(), replacement.iter().copied());
                let draft = String::from_utf16(&candidate).map_err(|_| StoreError::InvalidText)?;
                if !validate(&draft, [change.new_end; 2]) {
                    return Err(StoreError::InvalidPosition);
                }
            }
            self.change = Some(self.change.map_or(change, |previous| previous.then(change)));
            self.text.splice(range, replacement.iter().copied());
            if let Some(composition) = &mut self.composition {
                composition.range = change.rebase(&composition.range);
                composition.dirty = true;
            }
            self.invalidate_document_layout();
        }
        self.update_selection([change.new_end; 2]);
        Ok(change)
    }

    pub fn start_composition(&mut self, range: Range<usize>) -> bool {
        if !self.enabled
            || self.composition.is_some()
            || range.start > range.end
            || !self.valid_edit([range.start, range.end])
        {
            return false;
        }
        self.composition = Some(Composition {
            range,
            shown: None,
            dirty: true,
        });
        self.settle_if_unlocked();
        true
    }

    pub fn update_composition(&mut self, range: Range<usize>) {
        if range.start <= range.end
            && self.valid_edit([range.start, range.end])
            && let Some(composition) = &mut self.composition
            && composition.range != range
        {
            composition.range = range;
            composition.dirty = true;
            self.settle_if_unlocked();
        }
    }

    pub fn end_composition(&mut self) {
        let Some(composition) = self.composition.take() else {
            return;
        };
        let change = self.composition_change(&composition.range);
        self.settle_change(change, Some(composition));
    }

    fn invalidate_document_layout(&mut self) {
        self.area = None;
        self.geometry.clear();
        self.layout_requested = false;
    }

    pub fn set_area(&mut self, area: Option<PhysicalRect>) -> bool {
        let previous = std::mem::replace(&mut self.area, area);
        if area.is_none() || previous != area {
            self.geometry.retain(|(_, answer)| answer.is_none());
        }
        self.layout_requested = false;
        self.enabled && (area.is_some() || previous.is_some())
    }

    /// Resolve outstanding queries only at a settled host layout boundary.
    pub fn measure_layout(
        &mut self,
        mut measure: impl FnMut(LayoutQuery) -> Option<Measurement>,
    ) -> bool {
        let mut changed = false;
        for (query, answer) in &mut self.geometry {
            if answer.is_none() {
                *answer = measure(*query);
                changed |= answer.is_some();
            }
        }
        self.layout_requested = false;
        changed
    }

    fn lookup(&mut self, query: LayoutQuery) -> Option<Measurement> {
        if let Some((_, answer)) = self.geometry.iter().find(|(key, _)| *key == query) {
            if answer.is_some() {
                return *answer;
            }
        } else {
            // Bound memory even when a service probes every pixel during a drag.
            if self.geometry.len() == 128 {
                self.geometry.remove(0);
            }
            self.geometry.push((query, None));
        }
        if !self.layout_requested {
            self.layout_requested = true;
            self.events.push_back(Win32ImeEvent::RequestLayout);
        }
        None
    }

    pub fn text_area(&mut self, range: Range<usize>) -> Result<Option<PhysicalRect>, StoreError> {
        Ok(self.text_extent(range)?.map(|(rect, _)| rect))
    }

    pub fn text_extent(
        &mut self,
        range: Range<usize>,
    ) -> Result<Option<(PhysicalRect, bool)>, StoreError> {
        self.text()?;
        if !self.valid_range(&range) {
            return Err(StoreError::InvalidPosition);
        }
        if range.is_empty()
            && range.start == self.selection[1]
            && let Some(area) = self.area
        {
            return Ok(Some((area, false)));
        }
        Ok(
            match self.lookup(LayoutQuery::Range([range.start, range.end])) {
                Some(Measurement::Bounds(rect, clipped)) => Some((rect, clipped)),
                _ => None,
            },
        )
    }

    pub fn index_at(
        &mut self,
        client: [i32; 2],
        nearest: bool,
    ) -> Result<Option<Measurement>, StoreError> {
        self.text()?;
        if let Some(rect) = self.area
            && (rect.left..rect.right).contains(&client[0])
            && (rect.top..rect.bottom).contains(&client[1])
        {
            return Ok(Some(Measurement::Index(Some(self.selection[1]))));
        }
        Ok(self.lookup(LayoutQuery::Point { client, nearest }))
    }

    fn require_write(&self) -> Result<(), StoreError> {
        (self.active_lock == Some(LockAccess::ReadWrite))
            .then_some(())
            .ok_or(StoreError::NoLock)
    }

    fn valid_range(&self, range: &Range<usize>) -> bool {
        range.start <= range.end && valid_selection(&self.text, [range.start, range.end])
    }

    fn update_selection(&mut self, selection: [usize; 2]) {
        if self.selection != selection {
            self.selection = selection;
            self.invalidate_document_layout();
            if let Some(composition) = &mut self.composition {
                composition.dirty = true;
            }
        }
    }

    fn settle_if_unlocked(&mut self) {
        if self.active_lock.is_none() {
            self.settle();
        }
    }

    fn composition_change(&self, range: &Range<usize>) -> TextChange {
        self.change.map_or(
            TextChange {
                start: range.start,
                old_end: range.end,
                new_end: range.end,
            },
            |change| change.include(range),
        )
    }

    fn settle(&mut self) {
        if let Some(mut composition) = self.composition.take() {
            if composition.dirty {
                let change = self.composition_change(&composition.range);
                let units = &self.text[change.start..change.new_end];
                if !units.is_empty() || composition.shown.is_some() {
                    let selection_utf8 = self
                        .selection
                        .map(|index| utf8_offset(units, index.checked_sub(change.start)?));
                    let [anchor, caret] = selection_utf8;
                    let selection_utf8 = anchor.zip(caret).map(|(a, b)| (a.min(b), a.max(b)));
                    let range = change.start..change.old_end;
                    self.events.push_back(Win32ImeEvent::Preedit {
                        text: String::from_utf16_lossy(units),
                        selection_utf8,
                        replacement_utf16: Some(range.clone()),
                    });
                    composition.shown = Some(range);
                }
                composition.dirty = false;
            }
            self.composition = Some(composition);
        } else if let Some(change) = self.change {
            self.settle_change(change, None);
        } else if self.selection != self.committed_selection {
            self.committed_selection = self.selection;
            self.events
                .push_back(Win32ImeEvent::SetSelection(self.selection));
        }
    }

    fn settle_change(&mut self, change: TextChange, composition: Option<Composition>) {
        let range = change.start..change.old_end;
        let replacement = &self.text[change.start..change.new_end];
        if self.committed[range.clone()] == *replacement {
            if composition.is_some() {
                self.events.push_back(Win32ImeEvent::Cancel);
            }
            if self.selection != self.committed_selection {
                self.events
                    .push_back(Win32ImeEvent::SetSelection(self.selection));
            }
        } else {
            let text = String::from_utf16_lossy(replacement);
            let shown = composition.and_then(|composition| composition.shown);
            let event = if shown.as_ref() == Some(&range)
                && !text.is_empty()
                && self.selection == [change.new_end; 2]
            {
                Win32ImeEvent::Commit(text)
            } else {
                Win32ImeEvent::ReplaceRange {
                    range: range.clone(),
                    text,
                    selection: self.selection,
                }
            };
            self.events.push_back(event);
            self.committed.splice(range, replacement.iter().copied());
        }
        self.change = None;
        self.committed_selection = self.selection;
    }
}

fn valid_selection(text: &[u16], selection: [usize; 2]) -> bool {
    selection
        .into_iter()
        .all(|index| index <= text.len() && is_boundary(text, index))
}

fn is_boundary(text: &[u16], index: usize) -> bool {
    text.get(index)
        .is_none_or(|unit| !(0xdc00..=0xdfff).contains(unit))
}

fn utf8_offset(text: &[u16], index: usize) -> Option<usize> {
    let prefix = text.get(..index)?;
    is_boundary(text, index).then(|| {
        char::decode_utf16(prefix.iter().copied())
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
            .sum()
    })
}

fn changed_text(old: &[u16], new: &[u16]) -> TextChange {
    let mut start = old
        .iter()
        .zip(new)
        .take_while(|(old, new)| old == new)
        .count();
    if !is_boundary(old, start) || !is_boundary(new, start) {
        start -= 1;
    }
    let mut suffix = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(old, new)| old == new)
        .count();
    if !is_boundary(old, old.len() - suffix) || !is_boundary(new, new.len() - suffix) {
        suffix -= 1;
    }
    TextChange {
        start,
        old_end: old.len() - suffix,
        new_end: new.len() - suffix,
    }
}

#[cfg(test)]
mod tests;
