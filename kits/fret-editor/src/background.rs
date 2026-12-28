//! Revision-bound continuations for hosts without worker threads.
use super::*;
#[derive(Default)]
pub(super) struct Background {
    pub revision: u64,
    syntax: Option<SyntaxStepper<'static>>,
    search: Option<SearchStepper>,
    pub pass: Option<SyntaxPassResult>,
    scanned: usize,
    pub matches: Vec<SearchMatch>,
}
impl Background {
    pub fn cancel_search(&mut self) {
        self.search = None;
        self.matches.clear();
    }
    pub fn pending(&self) -> bool {
        self.syntax.is_some() || self.search.is_some()
    }
}
impl EditorView {
    pub(super) fn reset_language(&mut self) {
        self.background = Background {
            revision: self.revision,
            ..Default::default()
        };
        self.structural_folds.clear();
        self.refresh_language();
    }
    pub(super) fn remap_language(&mut self, changes: &ChangeDesc) {
        self.background.revision = self.revision;
        if let Some(pass) = &mut self.background.pass {
            pass.map(&self.rope, changes);
            self.structural_folds.clear();
            self.structural_folds.extend_from_slice(pass.folds());
        }
        if self.background.search.is_some() {
            self.schedule_search();
        } else {
            self.background.matches.clear();
        }
        self.refresh_language();
    }
    fn refresh_language(&mut self) {
        self.start_syntax();
        if self.rope.line_count() <= 4096
            && self.rope.len_bytes() <= 256 * 1024
            && self.rope.max_line_bytes() <= EXACT_WRAP_CEILING_BYTES
        {
            self.step_syntax(StepBudget::UNLIMITED);
        }
    }
    fn start_syntax(&mut self) {
        self.background.scanned = 0;
        self.background.syntax = Some(SyntaxStepper::refresh(
            &self.rope,
            self.grammar.clone(),
            self.background.pass.clone(),
        ));
    }
    fn step_syntax(&mut self, budget: StepBudget) {
        let Some(worker) = &mut self.background.syntax else {
            return;
        };
        let progress = worker.step(budget);
        self.background.scanned += worker.last_work().max_lines;
        if let StepResult::Done(pass) = progress {
            self.background.syntax = None;
            self.structural_folds.clear();
            self.structural_folds.extend_from_slice(pass.folds());
            self.background.pass = Some(pass);
            self.needs_layout = true;
        }
    }
    /// Lexical lines entered in the current or most recently completed pass.
    pub fn syntax_lines_scanned(&self) -> usize {
        self.background.scanned
    }
    /// Whether a host should advance a cooperative task before the next paint.
    pub fn background_pending(&self) -> bool {
        self.is_attached() && self.background.pending()
    }
    /// Starts a cancellable pass for the installed grammar and search query.
    pub fn schedule_background_work(&mut self) {
        if !self.is_attached() {
            return;
        }
        self.start_syntax();
        self.schedule_search();
    }
    fn schedule_search(&mut self) {
        self.background.search = self
            .search
            .query()
            .and_then(|q| SearchStepper::new(&self.rope, q.clone()).ok());
        self.background.matches.clear();
    }
    /// Schedules a custom static provider on the same revision.
    pub fn schedule_syntax(&mut self, provider: &'static dyn SyntaxProvider) {
        if !self.is_attached() {
            return;
        }
        self.background.scanned = 0;
        self.background.syntax = Some(SyntaxStepper::new(&self.rope, provider));
    }
    /// Advances one continuation within the shared frame budget. Returns whether more work remains.
    pub fn advance_background_work(&mut self, budget: StepBudget) -> bool {
        self.synchronize();
        if self.background.syntax.is_some() {
            self.step_syntax(budget);
        } else if let Some(worker) = &mut self.background.search
            && let StepResult::Done(_) = worker.step(budget)
        {
            self.background.matches = worker.matches().to_vec();
            self.background.search = None;
            self.needs_layout = true;
        }
        self.background.pending()
    }
    /// Last completed cooperative search on this revision.
    pub fn background_matches(&self) -> &[SearchMatch] {
        if self.is_attached() {
            &self.background.matches
        } else {
            &[]
        }
    }
}
