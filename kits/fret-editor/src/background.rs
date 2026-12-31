//! Revision-bound continuations driven by host frame budgets.
use super::*;
#[derive(Default)]
pub(super) struct Background {
    pub revision: u64,
    syntax: Option<SyntaxWork>,
    pub session: Option<Box<dyn IncrementalSyntaxSession>>,
    pub pass: Option<SyntaxPassResult>,
    scanned: usize,
}
enum SyntaxWork {
    Stream(SyntaxStepper<'static>),
    Session,
}
impl EditorView {
    pub(super) fn reset_language(&mut self) {
        self.install_language();
        self.refresh_language();
    }
    fn publish_syntax(&mut self, next: Option<SyntaxPassResult>) {
        // Offscreen chunk estimates depend on metrics. Resident paragraphs
        // still compare their precise transformed metric spans on acquisition.
        if self
            .background
            .pass
            .as_ref()
            .is_some_and(SyntaxPassResult::affects_metrics)
            || next.as_ref().is_some_and(SyntaxPassResult::affects_metrics)
        {
            self.work.invalidate_chunks();
        }
        self.background.pass = next;
        self.work.bracket_key = None;
        self.needs_layout = true;
    }
    fn install_language(&mut self) {
        self.background.revision = self.revision;
        self.background.session = self.grammar.create_session();
        self.publish_syntax(None);
    }
    pub(super) fn remap_language(&mut self, old: &Rope, changes: &ChangeDesc, endings: bool) {
        self.background.revision = self.revision;
        // Release any obsolete syntax stepper before remapping so unique Arc
        // ownership lets `map_with_endings` mutate checkpoints and token bases in place.
        self.background.syntax = None;
        if let Some(session) = &mut self.background.session {
            session.notify_edit(old, &self.rope, changes);
            // A changed ancestor may invalidate captures far from the edit.
            self.background.pass = None;
        } else if let Some(pass) = &mut self.background.pass {
            pass.map_with_endings(&self.rope, changes, endings);
        }
        if self.search.is_cooperative() {
            self.schedule_search();
        }
        self.refresh_language();
    }
    pub(super) fn refresh_language(&mut self) {
        self.start_syntax();
        if !self.config.deferred_syntax
            && self.rope.line_count() <= 4096
            && self.rope.len_bytes() <= 256 * 1024
            && self.rope.max_line_bytes() <= EXACT_WRAP_CEILING_BYTES
        {
            self.step_syntax(StepBudget::UNLIMITED);
        }
    }
    fn start_syntax(&mut self) {
        self.background.scanned = 0;
        self.background.syntax = Some(if self.background.session.is_some() {
            SyntaxWork::Session
        } else {
            SyntaxWork::Stream(match &self.grammar {
                Grammar::Owned(provider) => SyntaxStepper::refresh(
                    &self.rope,
                    provider.clone(),
                    self.background.pass.clone(),
                ),
                Grammar::Static(provider) => SyntaxStepper::new(&self.rope, *provider),
            })
        });
    }
    fn step_syntax(&mut self, budget: StepBudget) {
        let Some(worker) = &mut self.background.syntax else {
            return;
        };
        let progress = match worker {
            SyntaxWork::Session => self
                .background
                .session
                .as_mut()
                .expect("installed session")
                .step(&self.rope, budget),
            SyntaxWork::Stream(worker) => {
                let result = worker.step(budget);
                self.background.scanned += worker.last_work().max_lines;
                result
            }
        };
        if let StepResult::Done(pass) = progress {
            self.background.syntax = None;
            self.publish_syntax(Some(pass));
        }
    }
    /// Latest syntax publication, in absolute document byte coordinates.
    pub fn syntax_pass(&self) -> Option<&SyntaxPassResult> {
        if self.is_attached() {
            self.background.pass.as_ref()
        } else {
            None
        }
    }
    /// Lexical lines entered in the current or most recently completed pass.
    pub fn syntax_lines_scanned(&self) -> usize {
        self.background.scanned
    }
    /// Whether a host should advance a cooperative task before the next paint.
    pub fn background_pending(&self) -> bool {
        self.is_attached() && self.work_pending()
    }
    pub(super) fn work_pending(&self) -> bool {
        self.background.syntax.is_some()
            || (self.search.is_cooperative() && !self.search.is_scan_complete())
    }
    /// Starts a cancellable pass for the installed grammar and search query.
    pub fn schedule_background_work(&mut self) {
        if !self.is_attached() {
            return;
        }
        self.start_syntax();
        self.schedule_search();
    }
    /// Schedule the current query without restarting syntax. Subsequent edits
    /// rebind the index before the next viewport request.
    pub fn schedule_search(&mut self) {
        if self.is_attached() && self.search.is_active() {
            self.search
                .step_index(&self.rope, self.revision, StepBudget::new(0, 0, 0));
            self.needs_layout = true;
        }
    }
    /// Install a static provider for this and subsequent revisions. Unlike
    /// `set_grammar`, even small documents wait for the next background step.
    pub fn schedule_syntax(&mut self, provider: &'static dyn SyntaxProvider) {
        self.synchronize();
        if self.detached {
            return;
        }
        self.grammar = Grammar::Static(provider);
        self.install_language();
        self.start_syntax();
    }
    /// Advances one continuation within the shared frame budget. Returns whether more work remains.
    pub fn advance_background_work(&mut self, budget: StepBudget) -> bool {
        self.synchronize();
        if self.background.syntax.is_some() {
            self.step_syntax(budget);
        } else if !self.detached && self.search.is_cooperative() && !self.search.is_scan_complete()
        {
            let before = self.search.total_indexed_count();
            if self.search.step_index(&self.rope, self.revision, budget)
                || self.search.total_indexed_count() != before
            {
                self.invalidate_overview_cache();
                self.needs_layout = true;
            }
        }
        !self.detached && self.work_pending()
    }
    /// Last completed cooperative search on this revision.
    pub fn background_matches(&self) -> &[SearchMatch] {
        if self.is_attached() && self.search.is_cooperative() && self.search.is_scan_complete() {
            self.search.indexed_matches()
        } else {
            &[]
        }
    }
}
