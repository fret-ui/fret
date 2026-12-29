//! Borrowed lexer input and deterministic suspension points. A future here
//! only stores the scanner's locals. The host drives every poll explicitly.
use crate::{Rope, StepBudget};
use std::{
    borrow::Cow,
    future::{Future, poll_fn},
    ops::{Index, Range},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    task::{Context, Poll, Waker},
};

pub(super) fn complete<T>(task: impl Future<Output = T>) -> T {
    let mut task = std::pin::pin!(task);
    match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => unreachable!("unlimited syntax scan suspended"),
    }
}

// Shared with the owner of the pinned scan. Only the caller of step mutates
// these counters. Atomics keep a suspended pass movable between workers.
#[derive(Default)]
pub(super) struct Meter {
    bytes: AtomicUsize,
    steps: AtomicUsize,
    lines: AtomicUsize,
    pub(super) offset: AtomicUsize,
    // Header lookahead reserves input bytes without advancing the lexer cursor.
    visited: AtomicUsize,
    pub(super) processed: AtomicUsize,
}
impl Meter {
    pub(super) fn reset(&self, budget: StepBudget) {
        self.bytes.store(budget.max_bytes, Relaxed);
        self.steps.store(budget.max_steps, Relaxed);
        self.lines.store(budget.max_lines, Relaxed);
    }
    pub(super) fn remaining(&self) -> StepBudget {
        StepBudget::new(
            self.lines.load(Relaxed),
            self.bytes.load(Relaxed),
            self.steps.load(Relaxed),
        )
    }
    pub(super) fn used(&self, budget: StepBudget) -> StepBudget {
        StepBudget::new(
            budget.max_lines - self.lines.load(Relaxed),
            budget.max_bytes - self.bytes.load(Relaxed),
            budget.max_steps - self.steps.load(Relaxed),
        )
    }
    pub(super) async fn begin_line(&self) {
        poll_fn(|_| {
            let lines = self.lines.load(Relaxed);
            if lines == 0 || self.steps.load(Relaxed) == 0 {
                return Poll::Pending;
            }
            self.lines.store(lines - 1, Relaxed);
            Poll::Ready(())
        })
        .await
    }
    pub(super) async fn work(&self) {
        poll_fn(|_| {
            let steps = self.steps.load(Relaxed);
            if steps == 0 {
                return Poll::Pending;
            }
            self.steps.store(steps - 1, Relaxed);
            Poll::Ready(())
        })
        .await
    }
    pub(super) async fn through(&self, end: usize) {
        poll_fn(|_| {
            let at = self.offset.load(Relaxed);
            if at >= end {
                return Poll::Ready(());
            }
            let bytes = self.bytes.load(Relaxed);
            let steps = self.steps.load(Relaxed);
            let n = (end - at).min(bytes).min(steps);
            self.bytes.store(bytes - n, Relaxed);
            self.steps.store(steps - n, Relaxed);
            self.offset.store(at + n, Relaxed);
            if at + n == end {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

#[derive(Clone, Copy)]
enum Input<'a> {
    Flat(&'a str),
    Tree(&'a Rope, &'a Meter),
}
#[derive(Clone, Copy)]
pub(super) struct Bytes<'a> {
    input: Input<'a>,
    start: usize,
    end: usize,
}
impl<'a> Bytes<'a> {
    pub(super) fn flat(s: &'a str) -> Self {
        Self {
            input: Input::Flat(s),
            start: 0,
            end: s.len(),
        }
    }
    pub(super) fn tree(rope: &'a Rope, range: Range<usize>, meter: &'a Meter) -> Self {
        Self {
            input: Input::Tree(rope, meter),
            start: range.start,
            end: range.end,
        }
    }
    pub(super) fn len(self) -> usize {
        self.end - self.start
    }
    pub(super) fn tail(self, i: usize) -> Self {
        Self {
            start: self.start + i,
            ..self
        }
    }
    pub(super) fn get(self, i: usize) -> Option<&'a u8> {
        if i >= self.len() {
            return None;
        }
        let at = self.start + i;
        match self.input {
            Input::Flat(s) => s.as_bytes().get(at),
            Input::Tree(r, _) => {
                let (s, i, _) = r.leaf_with_base_at_byte(at)?;
                s.as_bytes().get(i)
            }
        }
    }
    pub(super) async fn visit(self, i: usize) {
        if let Input::Tree(_, meter) = self.input {
            // A failed lookahead may rewind (raw fences, attributes, JSON
            // keys). Revisiting a byte still consumes a scanner step.
            let end = self.start + (i + 1).min(self.len());
            if end < meter.visited.fetch_max(end, Relaxed) {
                meter.work().await;
            } else {
                meter.through(end).await;
            }
        }
    }
    pub(super) fn starts_with(self, prefix: &[u8]) -> bool {
        prefix
            .iter()
            .enumerate()
            .all(|(i, c)| self.get(i) == Some(c))
    }
    pub(super) fn is_char_boundary(self, i: usize) -> bool {
        self.get(i).is_none_or(|c| c & 0xc0 != 0x80)
    }
    pub(super) fn char_at(self, i: usize) -> Option<char> {
        if i >= self.len() {
            return None;
        }
        match self.input {
            Input::Flat(s) => s.get(self.start + i..)?.chars().next(),
            Input::Tree(r, _) => r.char_at(self.start + i),
        }
    }
    pub(super) fn text(self, range: Range<usize>) -> Cow<'a, str> {
        let r = self.start + range.start..self.start + range.end;
        match self.input {
            Input::Flat(s) => Cow::Borrowed(&s[r]),
            Input::Tree(rope, _) => rope.slice(r).unwrap().to_cow(),
        }
    }
    // All language keywords fit this bound. Long identifiers are never copied.
    pub(super) fn word(self, range: Range<usize>) -> Cow<'a, str> {
        if range.len() > 64 {
            Cow::Borrowed("_")
        } else {
            self.text(range)
        }
    }
    pub(super) async fn hashes(self, count: usize) -> bool {
        for i in 0..count {
            self.visit(i).await;
            if self.get(i) != Some(&b'#') {
                return false;
            }
        }
        true
    }
}
impl Index<usize> for Bytes<'_> {
    type Output = u8;
    fn index(&self, i: usize) -> &u8 {
        self.get(i).expect("in-bounds lexer offset")
    }
}
