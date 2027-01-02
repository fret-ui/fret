mod data;
mod fixture;
mod inspect;
mod interaction;
mod metrics;
mod pixels;
mod probe;
mod seats;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use fret_a11y::{Accessibility, GraftTarget, accesskit::TreeId};
use fret_base::BaseRuntime;
use fret_core::{SeatId, UiTree, layout::ViewportMetrics, paint::PaintCache};
use fret_data::{
    BlueprintError, DataStore, MountId, UiBlueprint,
    asset::{AssetProvider, AssetUri, LoadOutcome},
    blueprint::{BlueprintManifest, PropExpr, parse_story_id},
    frame::{SurfaceFrame, SurfaceFrameInput},
    patch::{CompiledModule, CustomTagSpec, EnvironmentScope, MountOptions},
    runtime::FretBundle,
    sandbox::{BlueprintDraft, SandboxPolicy},
    value::UiValue,
};
use fret_render::{Color, DrawList, Rect, UiSurface};
use fret_tooling::catalog::ProjectCatalog;
use fret_tooling::oracle::baseline::{AUDIT_BASELINE_FILE_NAME, AuditBaseline, AuditDate};
use fret_tooling::oracle::{self, OracleFinding, OracleReport, OracleVerdict};
use fret_tooling::patch::PatchPreview;
use fret_tooling::project::ProjectCompilation;
use fret_tooling::stress::{self, StressLimit, StressVariant};
use fret_tooling::syntax::ast::{self, AstNode, ParamMode};
use fret_tooling::{Diagnostic, Severity, check_error, check_error_with_file_uris};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CliResult, files::Sources, next, set_once, source_option, utf8};

use self::{
    fixture::Fixture,
    inspect::NodeLocation,
    metrics::{FrameWork, Metrics, WorkStage},
    pixels::CpuReport,
};

pub(super) const USAGE: &str = "Usage: fret preview <source.fret> [--entry <component>] [--inspect] [--check] \
[-o|--output|--out <preview.png>] [--format human|json] [--theme light|dark|high-contrast] \
[--size <width>x<height>] [--scale <dpi-scale>] [--rtl] [--reduced-motion] [--reduced-transparency] [--crisp-edges] [--coarse] [--allow-infinite-motion] [--pseudo-l10n] [--data <mock.json>] \
[--text-scale <factor>] [--input-role <role=seat>]... [--focus <key>|--focus-first] [--resting-border <key>] \
[--oracle] [--trace] [--overlay <annotated.png>] \
[--backend cpu|gpu] [--root <dir>] [--package @org/pkg=<dir>]... [--builtin] [--catalog <path>]";

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum PreviewTheme {
    Light,
    #[default]
    Dark,
    HighContrast,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum PreviewBackend {
    #[default]
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PreviewOptions {
    #[serde(skip)]
    pub catalog: ProjectCatalog,
    #[serde(skip)]
    pub restricted: bool,
    pub entry: Option<String>,
    /// Logical viewport dimensions before DPI scaling.
    pub size: [u32; 2],
    pub scale: f32,
    pub theme: PreviewTheme,
    pub rtl: bool,
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub crisp_edges: bool,
    pub coarse: bool,
    pub allow_infinite_motion: bool,
    pub pseudo_l10n: bool,
    pub data: Option<Value>,
    pub backend: PreviewBackend,
    pub png: bool,
    pub audit: bool,
    #[serde(skip)]
    pub overlay: bool,
    #[serde(skip)]
    pub stress_variant: Option<StressVariant>,
    pub text_scale: f32,
    pub input_roles: BTreeMap<String, SeatId>,
    pub focus: Option<String>,
    pub resting_border: Option<String>,
    #[serde(skip)]
    pub probe_first_focus: bool,
    #[serde(skip)]
    pub check_interactive: bool,
    /// Run mount, layout, and layout/truncation oracle extraction without allocating
    /// pixel framebuffers or running contrast/accessibility/interaction passes.
    #[serde(skip)]
    pub layout_only: bool,
    /// Emit the same per-step work counts in human output as in the check report.
    #[serde(skip)]
    pub trace: bool,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            catalog: ProjectCatalog::default(),
            restricted: false,
            entry: None,
            size: [800, 600],
            scale: 1.0,
            theme: PreviewTheme::default(),
            rtl: false,
            reduced_motion: false,
            reduced_transparency: false,
            crisp_edges: false,
            coarse: false,
            allow_infinite_motion: false,
            pseudo_l10n: false,
            data: None,
            backend: PreviewBackend::default(),
            png: false,
            audit: false,
            overlay: false,
            stress_variant: None,
            text_scale: 1.0,
            input_roles: BTreeMap::new(),
            focus: None,
            resting_border: None,
            probe_first_focus: false,
            check_interactive: false,
            layout_only: false,
            trace: false,
        }
    }
}

#[derive(Debug)]
pub(super) struct PreviewResult {
    pub report: PreviewReport,
    pub png: Option<Vec<u8>>,
}

#[derive(Debug, Serialize)]
pub(super) struct PreviewReport {
    uri: String,
    entry: Option<String>,
    backend: PreviewBackend,
    fixture: Fixture,
    pub(super) oracle: OracleReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<Metrics>,
    #[serde(skip)]
    trace: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    overlay: Option<Vec<oracle::OverlayMark>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    synthesis: Option<Synthesis>,
    pub(super) phases: Phases,
    diagnostics: Vec<Diagnostic>,
    issues: Vec<Issue>,
    coverage: Vec<CoverageLimit>,
    layout: BTreeMap<String, inspect::LayoutNode>,
    semantics: BTreeMap<String, inspect::SemanticNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interaction: Option<interaction::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<CpuReport>,
    #[serde(skip)]
    text_sample: Option<oracle::TextScaleSample>,
    #[serde(skip)]
    story: Option<String>,
}

#[derive(Debug, Serialize)]
struct Synthesis {
    host_paths: usize,
    limits: Vec<StressLimit>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Passed,
    Failed,
    #[default]
    Limited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Static,
    Mount,
    Layout,
    Semantics,
    Interaction,
    Pixels,
}

impl Phase {
    const ALL: [Self; 5] = [
        Self::Static,
        Self::Mount,
        Self::Layout,
        Self::Semantics,
        Self::Pixels,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Mount => "mount",
            Self::Layout => "layout",
            Self::Semantics => "semantics",
            Self::Interaction => "interaction",
            Self::Pixels => "pixels",
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Phases {
    #[serde(rename = "static")]
    static_check: Status,
    pub(super) mount: Status,
    layout: Status,
    semantics: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    interaction: Option<Status>,
    pixels: Status,
}

impl Phases {
    fn status(&mut self, phase: Phase) -> &mut Status {
        match phase {
            Phase::Static => &mut self.static_check,
            Phase::Mount => &mut self.mount,
            Phase::Layout => &mut self.layout,
            Phase::Semantics => &mut self.semantics,
            Phase::Interaction => self.interaction.get_or_insert(Status::Limited),
            Phase::Pixels => &mut self.pixels,
        }
    }

    fn cannot_preview(&self) -> bool {
        [self.static_check, self.mount, self.pixels].contains(&Status::Failed)
    }
}

#[derive(Debug, Serialize)]
struct Issue {
    phase: Phase,
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<NodeLocation>,
    #[serde(skip)]
    oracle: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    waived: bool,
}

#[derive(Debug, Serialize)]
struct CoverageLimit {
    phases: &'static [Phase],
    kind: &'static str,
    resource: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<NodeLocation>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct LayoutCoverageLimit {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage_limit: Option<oracle::CoverageLimit>,
    pub resource: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

const RUNTIME_PHASES: &[Phase] = &[Phase::Layout, Phase::Semantics, Phase::Pixels];
const PIXEL_PHASE: &[Phase] = &[Phase::Pixels];

impl PreviewReport {
    fn new(uri: &AssetUri, options: &PreviewOptions) -> CliResult<Self> {
        Ok(Self {
            uri: uri.to_string(),
            entry: options.entry.clone(),
            backend: options.backend,
            fixture: Fixture::new(options)?,
            oracle: OracleReport::default(),
            metrics: (!options.layout_only
                && (options.check_interactive || options.audit || options.trace))
                .then(Metrics::default),
            trace: options.trace,
            overlay: None,
            synthesis: None,
            phases: Phases::default(),
            diagnostics: Vec::new(),
            issues: Vec::new(),
            coverage: Vec::new(),
            layout: BTreeMap::new(),
            semantics: BTreeMap::new(),
            interaction: None,
            cpu: None,
            text_sample: None,
            story: None,
        })
    }

    pub(super) fn set_entry(&mut self, entry: &str) {
        self.entry = Some(entry.to_owned());
    }

    pub(super) fn has_failures(&self) -> bool {
        self.oracle.failed()
            || self.phases.cannot_preview()
            || [self.phases.layout, self.phases.semantics].contains(&Status::Failed)
            || self.phases.interaction == Some(Status::Failed)
    }

    pub(super) fn has_runtime_limits(&self) -> bool {
        [self.phases.mount, self.phases.layout, self.phases.semantics].contains(&Status::Limited)
            || self.phases.interaction == Some(Status::Limited)
            || self
                .synthesis
                .as_ref()
                .is_some_and(|report| !report.limits.is_empty())
    }

    pub(super) fn pixels_limited(&self) -> bool {
        self.phases.pixels == Status::Limited
    }

    pub(super) fn verified(&self) -> bool {
        !self.has_failures()
            && !self.has_runtime_limits()
            && self.phases.pixels == Status::Passed
            && self.diagnostics.is_empty()
    }

    /// Collects every layout-affecting coverage limit for this preview run.
    pub(super) fn layout_coverage_limits(&self) -> Vec<LayoutCoverageLimit> {
        let mut limits = Vec::new();
        for limit in &self.coverage {
            if !limit.phases.contains(&Phase::Layout) {
                continue;
            }
            let coverage_limit = match limit.kind {
                "pending_source" => Some(oracle::CoverageLimit::SurfaceUnavailable),
                _ => Some(oracle::CoverageLimit::HostFixtureIncomplete),
            };
            limits.push(LayoutCoverageLimit {
                kind: limit.kind,
                coverage_limit,
                resource: limit.resource.clone(),
                message: None,
            });
        }
        let had_phase_limits = !limits.is_empty();
        for finding in self.oracle.findings() {
            let Some(coverage_limit) = finding.coverage_limit() else {
                continue;
            };
            let layout_relevant = finding.layout_rule_id().is_some()
                || matches!(
                    coverage_limit,
                    oracle::CoverageLimit::NonScalablePxFonts
                        | oracle::CoverageLimit::SurfaceUnavailable
                )
                || (coverage_limit == oracle::CoverageLimit::HostFixtureIncomplete
                    && self.phases.layout == Status::Limited
                    && !had_phase_limits);
            if layout_relevant {
                limits.push(LayoutCoverageLimit {
                    kind: "oracle",
                    coverage_limit: Some(coverage_limit),
                    resource: finding.rule_id().to_owned(),
                    message: Some(finding.message().to_owned()),
                });
            }
        }
        if self.phases.layout == Status::Limited && limits.is_empty() {
            limits.push(LayoutCoverageLimit {
                kind: "layout",
                coverage_limit: Some(oracle::CoverageLimit::HostFixtureIncomplete),
                resource: self.uri.clone(),
                message: Some("Layout coverage is incomplete".into()),
            });
        }
        limits
    }

    pub(super) fn unprovided_parameters(
        uri: &AssetUri,
        entry: &str,
        options: &PreviewOptions,
        parameters: &[String],
        generic: bool,
    ) -> CliResult<Self> {
        let mut report = Self::new(uri, options)?;
        report.entry = Some(entry.into());
        report.phases.static_check = Status::Passed;
        report.limit_entry(entry, parameters, generic);
        report.finish_runtime();
        Ok(report)
    }

    fn limit_entry(&mut self, entry: &str, parameters: &[String], generic: bool) {
        self.phases.mount = Status::Limited;
        for param in parameters {
            self.limit(&[Phase::Mount], "required_parameter", param, None);
        }
        if generic {
            self.limit(&[Phase::Mount], "type_arguments", entry, None);
        }
        self.issues.push(Issue {
            phase: Phase::Mount,
            kind: "entry_needs_arguments",
            message: "Select a runnable component with --entry or preview a wrapper that supplies the required arguments and type arguments".into(),
            node: None,
            oracle: false,
            waived: false,
        });
    }

    fn record_oracle(&mut self, mut finding: OracleFinding) {
        if self.fixture.allow_infinite_motion
            && finding.rule_id() == "FRT-RT-008"
            && finding.verdict() == oracle::OracleVerdict::Fail
            && let oracle::Measurements::Wake { active, idle } = finding.measurements()
            && active
                .as_ref()
                .is_none_or(oracle::WakeObservation::only_repeating_motion)
            && idle.only_repeating_motion()
        {
            finding = finding.with_outcome(
                oracle::OracleVerdict::NeedsReview,
                oracle::OracleStatus::Measured,
                oracle::OracleSeverity::Info,
                "Repeating animation is allowed for this preview",
            );
        }
        if finding.repro().is_none() {
            finding = finding.with_repro(self.fixture.oracle_repro());
        }
        self.oracle.push(finding);
    }

    fn record_work(&mut self, probe: &mut probe::PreviewProbe<'_>, stage: WorkStage) {
        if let Some(metrics) = &mut self.metrics
            && let Some(work) = &mut probe.work
        {
            work.flush(metrics, stage);
        }
    }

    fn inspect_resting(&mut self, probe: &mut probe::PreviewProbe<'_>, public_draw: &DrawList) {
        let Some(metrics) = &mut self.metrics else {
            return;
        };
        let quads = oracle::inspect_resting_quads(public_draw, probe.input.scale_factor());
        let (tree, _, text, _, draw) = probe.runtime.reborrow().into_parts();
        let glyphs = oracle::inspect_glyph_descenders(
            tree,
            probe.input.root,
            text,
            draw,
            probe.input.scale_factor(),
        );
        let zero_ink =
            oracle::inspect_zero_ink(probe.runtime.tree(), probe.input.root, public_draw);
        metrics.fs_simple_ratio = quads.ratio();
        metrics.glyph_descender_self_clip =
            (glyphs.sampled_glyphs() > 0).then_some(if glyphs.findings().is_empty() {
                OracleVerdict::Pass
            } else {
                OracleVerdict::Fail
            });
        for finding in quads
            .finding()
            .into_iter()
            .chain(glyphs.into_findings())
            .chain(zero_ink)
        {
            self.record_oracle(finding);
        }
    }

    fn fail(
        &mut self,
        phase: Phase,
        kind: &'static str,
        message: impl Into<String>,
        node: Option<NodeLocation>,
    ) {
        *self.phases.status(phase) = Status::Failed;
        self.issues.push(Issue {
            phase,
            kind,
            message: message.into(),
            node,
            oracle: false,
            waived: false,
        });
    }

    fn fail_oracle(
        &mut self,
        phase: Phase,
        rule: &'static str,
        message: impl Into<String>,
        node: Option<NodeLocation>,
        finding: OracleFinding,
    ) {
        debug_assert_eq!(finding.rule_id(), rule);
        self.fail(phase, rule, message, node);
        self.issues
            .last_mut()
            .expect("issue was just recorded")
            .oracle = true;
        self.record_oracle(finding);
    }

    pub(super) fn apply_baseline(
        &mut self,
        baseline: &AuditBaseline,
        file: &str,
        today: AuditDate,
    ) {
        let waived = self
            .oracle
            .apply_baseline(baseline, file, self.story.as_deref(), today);
        for issue in &mut self.issues {
            issue.waived = issue.oracle && waived.contains(issue.kind);
        }
        for phase in [Phase::Layout, Phase::Semantics] {
            if self
                .issues
                .iter()
                .any(|issue| issue.phase == phase && issue.waived)
                && !self
                    .issues
                    .iter()
                    .any(|issue| issue.phase == phase && !issue.waived)
            {
                *self.phases.status(phase) = Status::Passed;
            }
        }
        self.apply_coverage();
    }

    fn limit(
        &mut self,
        phases: &'static [Phase],
        kind: &'static str,
        resource: impl Into<String>,
        node: Option<NodeLocation>,
    ) {
        self.coverage.push(CoverageLimit {
            phases,
            kind,
            resource: resource.into(),
            node,
        });
    }

    fn apply_coverage(&mut self) {
        for limit in &self.coverage {
            for &phase in limit.phases {
                let status = self.phases.status(phase);
                if *status == Status::Passed {
                    *status = Status::Limited;
                }
            }
        }
    }

    fn finish_runtime(&mut self) {
        self.apply_coverage();
        if self.phases.mount != Status::Passed {
            self.oracle.limit(
                oracle::CoverageLimit::SurfaceUnavailable,
                "Static checks or mounting prevented a runtime inspection",
            );
        } else if self.coverage.iter().any(|limit| {
            limit
                .phases
                .iter()
                .any(|phase| matches!(phase, Phase::Layout | Phase::Semantics))
        }) {
            self.oracle.limit(
                oracle::CoverageLimit::HostFixtureIncomplete,
                "Host data, localization, or controllers limit the inspected fixture",
            );
        }
        self.oracle
            .fill_missing_repro(|| self.fixture.oracle_repro());
    }

    fn blueprint_error(&mut self, phase: Phase, error: &BlueprintError, tags: &[CustomTagSpec]) {
        *self.phases.status(phase) = Status::Failed;
        self.diagnostics.extend(check_error(error, &self.uri, tags));
    }

    pub(super) fn write_text(&mut self, out: &mut impl Write) -> io::Result<()> {
        let phases = Phase::ALL
            .into_iter()
            .chain(self.phases.interaction.map(|_| Phase::Interaction));
        for phase in phases {
            let status = match self.phases.status(phase) {
                Status::Passed => "passed",
                Status::Failed => "failed",
                Status::Limited => "limited",
            };
            writeln!(out, "{} {status}", phase.name())?;
        }
        if let Some(interaction) = &self.interaction {
            interaction.write_text(out)?;
        }
        for diagnostic in &self.diagnostics {
            writeln!(out, "{diagnostic}")?;
        }
        for issue in &self.issues {
            if issue.waived {
                continue;
            }
            write!(out, "{} {}", issue.phase.name(), issue.kind)?;
            if let Some(node) = &issue.node {
                write!(out, " {node}")?;
            }
            writeln!(out, " — {}", issue.message)?;
        }
        for limit in &self.coverage {
            write!(out, "coverage {} {:?}", limit.kind, limit.resource)?;
            if let Some(node) = &limit.node {
                write!(out, " {node}")?;
            }
            writeln!(out)?;
        }
        for finding in self.oracle.findings() {
            if finding.verdict() != OracleVerdict::Pass {
                writeln!(
                    out,
                    "oracle {} {:?} — {}",
                    finding.rule_id(),
                    finding.verdict(),
                    finding.message()
                )?;
                if let Some(baseline) = finding.baseline() {
                    let label = if baseline.expired() {
                        "expired waiver"
                    } else {
                        "waived"
                    };
                    writeln!(
                        out,
                        "  {label} ({}, {}) — {}",
                        baseline.owner(),
                        baseline.expires(),
                        baseline.rationale()
                    )?;
                }
            }
        }
        if let Some(cpu) = &self.cpu {
            cpu.write_text(out)?;
        }
        if self.trace
            && let Some(metrics) = &self.metrics
        {
            metrics.write_trace(out)?;
        }
        if let Some(overlay) = &self.overlay {
            for mark in overlay {
                writeln!(
                    out,
                    "{} {} {:?}",
                    mark.id(),
                    mark.rule_id(),
                    mark.pixel_box()
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub(super) struct PreviewDiff<'a> {
    layout: Vec<Change<'a, inspect::LayoutNode>>,
    semantics: Vec<Change<'a, inspect::SemanticNode>>,
}

#[derive(Debug, Serialize)]
struct Change<'a, T> {
    node: &'a str,
    before: Option<&'a T>,
    after: Option<&'a T>,
}

/// Compares two independent mounts using authored keys scoped to their tree position.
pub(super) fn diff<'a>(before: &'a PreviewReport, after: &'a PreviewReport) -> PreviewDiff<'a> {
    fn changed<'a, T: PartialEq>(
        before: &'a BTreeMap<String, T>,
        after: &'a BTreeMap<String, T>,
    ) -> Vec<Change<'a, T>> {
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        keys.into_iter()
            .filter_map(|key| {
                let (before, after) = (before.get(key), after.get(key));
                (before != after).then_some(Change {
                    node: key,
                    before,
                    after,
                })
            })
            .collect()
    }

    PreviewDiff {
        layout: changed(&before.layout, &after.layout),
        semantics: changed(&before.semantics, &after.semantics),
    }
}

/// Retains a checked standalone blueprint so multi-viewport matrices compile it once.
pub(super) struct PreparedSource<'a> {
    uri: &'a AssetUri,
    state: PreparedSourceState,
}

enum PreparedSourceState {
    Ready {
        blueprint: Box<UiBlueprint>,
        compiled: Option<Arc<CompiledModule>>,
        diagnostics: Vec<Diagnostic>,
    },
    Pending(Vec<AssetUri>),
    Error(Vec<Diagnostic>),
}

impl PreparedSource<'_> {
    pub(super) fn render(&self, options: &PreviewOptions) -> CliResult<PreviewResult> {
        match &self.state {
            PreparedSourceState::Ready {
                blueprint,
                compiled,
                diagnostics,
            } => preview_checked(
                self.uri,
                Candidate::Source(blueprint),
                compiled.as_ref(),
                diagnostics.clone(),
                options,
                None,
            ),
            PreparedSourceState::Pending(uris) => {
                let mut report = PreviewReport::new(self.uri, options)?;
                report.fail(
                    Phase::Static,
                    "pending_source",
                    "waiting for source bytes",
                    None,
                );
                for uri in uris {
                    report.limit(&Phase::ALL, "pending_source", uri.to_string(), None);
                }
                report.oracle.limit(
                    oracle::CoverageLimit::SurfaceUnavailable,
                    "The source could not be loaded for runtime inspection",
                );
                Ok(PreviewResult { report, png: None })
            }
            PreparedSourceState::Error(diagnostics) => {
                let mut report = PreviewReport::new(self.uri, options)?;
                report.diagnostics.clone_from(diagnostics);
                report.phases.static_check = Status::Failed;
                report.oracle.limit(
                    oracle::CoverageLimit::SurfaceUnavailable,
                    "The source could not be loaded for runtime inspection",
                );
                Ok(PreviewResult { report, png: None })
            }
        }
    }
}

/// Loads, checks, and compiles a standalone `.fret` entry once for reuse across fixtures.
pub(super) fn prepare_uri<'a>(
    provider: &mut dyn AssetProvider,
    uri: &'a AssetUri,
    options: &PreviewOptions,
) -> CliResult<PreparedSource<'a>> {
    let state = match crate::files::load_blueprint(provider, uri, options.catalog.tags()) {
        Ok(LoadOutcome::Ready(blueprint)) => {
            let (compiled, diagnostics) =
                crate::check::inspect_blueprint(&blueprint, provider, &options.catalog);
            PreparedSourceState::Ready {
                blueprint: Box::new(blueprint),
                compiled,
                diagnostics,
            }
        }
        Ok(LoadOutcome::Pending { uris, .. }) => PreparedSourceState::Pending(uris),
        Err(error) => PreparedSourceState::Error(crate::check::load_diagnostics(
            &error,
            uri,
            &options.catalog,
        )),
    };
    Ok(PreparedSource { uri, state })
}

/// Loads the entry and its imports through the caller's provider, including any overlay.
pub(super) fn preview_uri(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    options: &PreviewOptions,
) -> CliResult<PreviewResult> {
    match crate::files::load_blueprint(provider, uri, options.catalog.tags()) {
        Ok(LoadOutcome::Ready(blueprint)) => {
            if options.stress_variant.is_some()
                && let Ok(entry) = requested_entry(&blueprint, options)
                && let Some((wrapper, source)) = stress::parameter_fixture(&blueprint, entry)
            {
                let sources = [(source.uri().to_owned(), source)].into();
                let mut overlay = fret_tooling::SourceOverlay::new(provider, &sources);
                let mut result = preview_uri(
                    &mut overlay,
                    uri,
                    &PreviewOptions {
                        entry: Some(wrapper),
                        ..options.clone()
                    },
                )?;
                result.report.entry = Some(entry.to_owned());
                return Ok(result);
            }
            preview_candidate(provider, uri, Candidate::Source(&blueprint), options, None)
        }
        Ok(LoadOutcome::Pending { uris, .. }) => {
            let mut report = PreviewReport::new(uri, options)?;
            report.fail(
                Phase::Static,
                "pending_source",
                "waiting for source bytes",
                None,
            );
            for uri in uris {
                report.limit(&Phase::ALL, "pending_source", uri.to_string(), None);
            }
            report.oracle.limit(
                oracle::CoverageLimit::SurfaceUnavailable,
                "The source could not be loaded for runtime inspection",
            );
            Ok(PreviewResult { report, png: None })
        }
        Err(error) => {
            let mut report = PreviewReport::new(uri, options)?;
            report.diagnostics = crate::check::load_diagnostics(&error, uri, &options.catalog);
            report.phases.static_check = Status::Failed;
            report.oracle.limit(
                oracle::CoverageLimit::SurfaceUnavailable,
                "The source could not be loaded for runtime inspection",
            );
            Ok(PreviewResult { report, png: None })
        }
    }
}

/// Runs the same preview pipeline on a manifest-backed App, including linked dependencies.
pub(super) fn preview_project(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    project: &ProjectCompilation,
    options: &PreviewOptions,
) -> CliResult<PreviewResult> {
    prepare_project(provider, uri, project, &options.catalog).render(options)
}

/// Retains the checked mount adapter when presenting a project in multiple fixtures.
pub(super) struct PreparedProject<'a> {
    uri: &'a AssetUri,
    project: &'a ProjectCompilation,
    pub(super) compiled: Option<Arc<CompiledModule>>,
    pub(super) bundle: Option<&'a FretBundle>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

impl PreparedProject<'_> {
    pub(super) fn stress_fixture(
        &self,
        options: &PreviewOptions,
    ) -> Option<(String, String, ProjectCompilation)> {
        let compiled = self.compiled.as_deref()?;
        let entry = requested_entry(compiled.documents(), options).ok()?;
        let (caller, project) = stress::project_parameter_fixture(self.project, entry)?;
        Some((entry.to_owned(), caller, project))
    }

    pub(super) fn render(&self, options: &PreviewOptions) -> CliResult<PreviewResult> {
        if let Some(compiled) = &self.compiled {
            preview_checked(
                self.uri,
                Candidate::Project {
                    blueprint: compiled.documents(),
                    bundle: self.bundle,
                    project: Some(self.project),
                },
                Some(compiled),
                self.diagnostics.clone(),
                options,
                None,
            )
        } else {
            let mut report = PreviewReport::new(self.uri, options)?;
            report.diagnostics.clone_from(&self.diagnostics);
            report.phases.static_check = Status::Failed;
            report.finish_runtime();
            Ok(PreviewResult { report, png: None })
        }
    }
}

pub(super) fn prepare_project<'a>(
    provider: &dyn AssetProvider,
    uri: &'a AssetUri,
    project: &'a ProjectCompilation,
    catalog: &ProjectCatalog,
) -> PreparedProject<'a> {
    let (blueprint, mut diagnostics) = project_blueprint(provider, project, uri, catalog);
    let compiled = blueprint.and_then(|blueprint| match blueprint.compile(catalog.tags()) {
        Ok(compiled) => Some(compiled),
        Err(error) => {
            diagnostics.extend(check_error_with_file_uris(
                &error,
                uri.as_str(),
                &project.source_uris(),
            ));
            None
        }
    });
    PreparedProject {
        uri,
        project,
        compiled,
        bundle: project.bundle(),
        diagnostics,
    }
}

pub(super) fn project_blueprint(
    provider: &dyn AssetProvider,
    project: &ProjectCompilation,
    uri: &AssetUri,
    catalog: &ProjectCatalog,
) -> (Option<UiBlueprint>, Vec<Diagnostic>) {
    let mut diagnostics =
        crate::check::project_diagnostics(project, provider.package_roots(), catalog);
    if diagnostics
        .iter()
        .any(|item| item.severity == Severity::Error)
    {
        return (None, diagnostics);
    }
    if let Some(source) = project.entry_source()
        && uri.rel_path().ends_with(".fret")
        && !project.matches_entry(uri)
    {
        diagnostics.push(Diagnostic::unresolved(
            uri.as_str(),
            format!(
                "preview the App entry `{}` and select its component with --entry",
                source.uri()
            ),
        ));
        return (None, diagnostics);
    }
    let blueprint = match project.blueprint() {
        Ok(Some(blueprint)) => Some(blueprint),
        Ok(None) => {
            diagnostics.push(Diagnostic::unresolved(
                uri.as_str(),
                "preview requires an App bundle; mount this component from an App entry",
            ));
            None
        }
        Err(error) => {
            diagnostics.extend(check_error_with_file_uris(
                &error,
                uri.as_str(),
                &project.source_uris(),
            ));
            None
        }
    };
    (blueprint, diagnostics)
}

pub(super) fn preview_patch_baseline(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    blueprint: &UiBlueprint,
    options: &PreviewOptions,
) -> CliResult<(PreviewReport, Option<PatchPreview>)> {
    let mut mount = None;
    let result = preview_candidate(
        provider,
        uri,
        Candidate::Source(blueprint),
        options,
        Some(&mut mount),
    )?;
    Ok((result.report, mount))
}

/// Mounts a loaded in-memory draft under the caller's policy. PNG bytes are returned in memory.
/// Use a workspace-scoped provider for the shared checker and authorize source loads separately.
#[cfg(test)]
pub(super) fn preview_draft(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    draft: &BlueprintDraft,
    options: &PreviewOptions,
    policy: &SandboxPolicy,
    namespace: Option<MountId>,
) -> CliResult<PreviewResult> {
    preview_candidate(
        provider,
        uri,
        Candidate::Draft {
            draft,
            policy,
            namespace,
        },
        options,
        None,
    )
}

pub(super) fn preview_loaded(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    blueprint: &UiBlueprint,
    options: &PreviewOptions,
) -> CliResult<PreviewResult> {
    preview_candidate(provider, uri, Candidate::Source(blueprint), options, None)
}

enum Candidate<'a> {
    Source(&'a UiBlueprint),
    Project {
        blueprint: &'a UiBlueprint,
        bundle: Option<&'a FretBundle>,
        project: Option<&'a ProjectCompilation>,
    },
    #[cfg(test)]
    Draft {
        draft: &'a BlueprintDraft,
        policy: &'a SandboxPolicy,
        namespace: Option<MountId>,
    },
}

impl<'a> Candidate<'a> {
    fn source(&self) -> &'a UiBlueprint {
        match self {
            Self::Source(source) => source,
            Self::Project { blueprint, .. } => blueprint,
            #[cfg(test)]
            Self::Draft { draft, .. } => draft.source(),
        }
    }

    fn bundle(&self) -> Option<&'a FretBundle> {
        match self {
            Self::Project { bundle, .. } => *bundle,
            _ => None,
        }
    }

    fn source_uris(&self) -> BTreeMap<u32, &'a str> {
        match self {
            Self::Project {
                project: Some(project),
                ..
            } => project.source_uris(),
            _ => BTreeMap::new(),
        }
    }
}

fn preview_candidate(
    provider: &mut dyn AssetProvider,
    uri: &AssetUri,
    candidate: Candidate<'_>,
    options: &PreviewOptions,
    patch_mount: Option<&mut Option<PatchPreview>>,
) -> CliResult<PreviewResult> {
    let blueprint = candidate.source();
    let (compiled, diagnostics) =
        crate::check::inspect_blueprint(blueprint, provider, &options.catalog);
    preview_checked(
        uri,
        candidate,
        compiled.as_ref(),
        diagnostics,
        options,
        patch_mount,
    )
}

fn preview_checked(
    uri: &AssetUri,
    candidate: Candidate<'_>,
    compiled: Option<&Arc<CompiledModule>>,
    diagnostics: Vec<Diagnostic>,
    options: &PreviewOptions,
    patch_mount: Option<&mut Option<PatchPreview>>,
) -> CliResult<PreviewResult> {
    let mut report = PreviewReport::new(uri, options)?;
    let blueprint = candidate.source();
    report.story = story_id(blueprint);
    let has_errors = diagnostics
        .iter()
        .any(|item| item.severity == Severity::Error);
    report.diagnostics = diagnostics;
    let png = if let Some(compiled) = compiled.filter(|_| !has_errors) {
        match requested_entry(blueprint, options) {
            Ok(entry) => match compiled.manifest(entry) {
                Ok(manifest) => {
                    report.entry = Some(entry.to_owned());
                    report.phases.static_check = Status::Passed;
                    if let Some(component) = entry_module(blueprint).and_then(|module| {
                        module.components().find(|component| {
                            component_name(component)
                                .as_ref()
                                .is_some_and(|name| name.text() == entry)
                        })
                    }) {
                        let required = component_parameters(&component);
                        let generic = component.type_params().is_some();
                        if !required.is_empty() || generic {
                            report.limit_entry(entry, &required, generic);
                            report.finish_runtime();
                            return Ok(PreviewResult { report, png: None });
                        }
                    }
                    let check_text_scale = !options.layout_only && options.text_scale == 2.0;
                    let mut unscaled = None;
                    if check_text_scale {
                        let control_options = PreviewOptions {
                            text_scale: 1.0,
                            png: false,
                            overlay: false,
                            ..options.clone()
                        };
                        let mut control = PreviewReport::new(uri, &control_options)?;
                        control.metrics = None;
                        control.entry.clone_from(&report.entry);
                        render_entry(
                            &mut control,
                            &candidate,
                            compiled,
                            &manifest,
                            &control_options,
                            None,
                            RenderMode::Preview {
                                text_scale: true,
                                unscaled: None,
                            },
                        )?;
                        unscaled = control.text_sample;
                    }
                    render_entry(
                        &mut report,
                        &candidate,
                        compiled,
                        &manifest,
                        options,
                        patch_mount,
                        RenderMode::Preview {
                            text_scale: check_text_scale,
                            unscaled: unscaled.as_ref(),
                        },
                    )?
                }
                Err(error) => {
                    report.blueprint_error(Phase::Static, &error, options.catalog.tags());
                    None
                }
            },
            Err(message) => {
                report.fail(Phase::Static, "entry", message, None);
                None
            }
        }
    } else {
        report.phases.static_check = Status::Failed;
        None
    };
    report.finish_runtime();
    Ok(PreviewResult { report, png })
}

pub(super) fn source_module(source: &str) -> Option<ast::Module> {
    ast::Module::cast(fret_tooling::syntax::parse(source).root())
}

pub(super) fn entry_module(blueprint: &UiBlueprint) -> Option<ast::Module> {
    source_module(std::str::from_utf8(blueprint.source_snapshot(0)?.bytes()).ok()?)
}

pub(super) fn component_name(
    component: &ast::Component,
) -> Option<fret_tooling::syntax::SyntaxToken> {
    component.name()?.segments().next()
}

pub(super) fn component_parameters(component: &ast::Component) -> Vec<String> {
    let Some(parameters) = component.parameters() else {
        return Vec::new();
    };
    parameters
        .parameters()
        .filter(|param| {
            param.inout_kind() == Some(ast::InoutKind::Controlled)
                || (param.mode() == ParamMode::Input && param.default_value().is_none())
        })
        .filter_map(|param| Some(param.name()?.segments().next()?.text().to_owned()))
        .collect()
}

pub(super) fn skin_entry(
    uri: &AssetUri,
    compiled: &Arc<CompiledModule>,
    bundle: Option<&FretBundle>,
    entry: &str,
    options: &PreviewOptions,
) -> CliResult<PreviewReport> {
    let mut report = PreviewReport::new(uri, options)?;
    report.entry = Some(entry.into());
    report.phases.static_check = Status::Passed;
    report.phases.interaction = Some(Status::Limited);
    let manifest = compiled.manifest(entry)?;
    render_entry(
        &mut report,
        &Candidate::Project {
            blueprint: compiled.documents(),
            bundle,
            project: None,
        },
        compiled,
        &manifest,
        options,
        None,
        RenderMode::SkinSuite,
    )?;
    report.finish_runtime();
    Ok(report)
}

fn entry_name<'a>(
    blueprint: &'a UiBlueprint,
    explicit: Option<&'a str>,
) -> Result<&'a str, String> {
    if let Some(entry) = explicit {
        return Ok(entry);
    }
    let entries: Vec<_> = blueprint
        .declarations("component")
        .filter(|entry| entry.span().file_id == 0)
        .filter_map(|entry| {
            Some((
                entry.arg(0)?.as_str()?,
                entry.exported() && entry.prop("@export-package").is_none(),
            ))
        })
        .collect();
    let mut exported: Vec<_> = entries
        .iter()
        .filter_map(|&(name, public)| public.then_some(name))
        .collect();
    if exported.is_empty() {
        exported.extend(entries.into_iter().map(|(name, _)| name));
    }
    match exported.as_slice() {
        [entry] => Ok(entry),
        [] => Err("no component declared in the entry source".into()),
        _ => Err(format!(
            "select a component with --entry ({})",
            exported.join(", ")
        )),
    }
}

fn story_id(blueprint: &UiBlueprint) -> Option<String> {
    let source = std::str::from_utf8(blueprint.source_snapshot(0)?.bytes()).ok()?;
    parse_story_id(source).ok().flatten().map(|(id, _)| id)
}

fn requested_entry<'a>(
    blueprint: &'a UiBlueprint,
    options: &'a PreviewOptions,
) -> Result<&'a str, String> {
    entry_name(
        blueprint,
        options.entry.as_deref().or_else(|| {
            story_id(blueprint)
                .is_some()
                .then_some(fret_tooling::stories::STORY_ENTRY)
        }),
    )
}

enum RenderMode<'a> {
    Preview {
        text_scale: bool,
        unscaled: Option<&'a oracle::TextScaleSample>,
    },
    SkinSuite,
}

fn render_entry(
    report: &mut PreviewReport,
    candidate: &Candidate<'_>,
    compiled: &Arc<CompiledModule>,
    manifest: &BlueprintManifest,
    options: &PreviewOptions,
    patch_mount: Option<&mut Option<PatchPreview>>,
    mode: RenderMode<'_>,
) -> CliResult<Option<Vec<u8>>> {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let fixture = &report.fixture;
    tree.set_reduced_motion(options.reduced_motion);
    let warmup = fixture.frames;
    let blueprint = candidate.source();
    let locale = fixture.install_locale(&mut tree, &mut store);
    let entry = report
        .entry
        .as_deref()
        .expect("the entry has been validated");
    let tags = compiled.custom_tags();
    let stress = match options.stress_variant {
        Some(variant) => {
            let fixture = match candidate {
                Candidate::Project {
                    project: Some(project),
                    ..
                } => stress::synthesize_project(compiled, project, entry, variant),
                _ => stress::synthesize(compiled, entry, variant),
            };
            match fixture {
                Ok(fixture) => Some(fixture),
                Err(error) => {
                    report.blueprint_error(Phase::Mount, &error, tags);
                    return Ok(None);
                }
            }
        }
        None => None,
    };
    let mut mock = stress
        .as_ref()
        .map_or_else(BTreeSet::new, |stress| stress.install_host_data(&mut store));
    report.synthesis = stress.as_ref().map(|stress| Synthesis {
        host_paths: mock.len(),
        limits: stress.limits.clone(),
    });
    mock.extend(data::install(&mut store, compiled, options.data.as_ref())?);
    let environment = fixture.environment(ViewportMetrics::new(options.size.map(|n| n as f32)));
    let viewport = environment.viewport;
    let mut mount = MountOptions::default().with(|config| {
        config.track_changes = true;
        config.allow_incomplete_parameters = true;
        config.environment = EnvironmentScope::Initial(environment);
        config.input_roles = options
            .input_roles
            .iter()
            .map(|(role, seat)| (role.as_str().into(), *seat))
            .collect();
    });
    let mut base = BaseRuntime::default();
    let restricted = options.restricted.then(|| {
        let namespace = MountId("ai.preview".into());
        let mut policy = SandboxPolicy::for_mount(namespace.clone());
        for external in blueprint.declarations("extern").filter(|node| {
            node.prop("read-only").is_some_and(|entry| {
                matches!(entry.value(), PropExpr::Literal(UiValue::Bool(true)))
            })
        }) {
            if let Some(path) = external.arg(0).and_then(|arg| arg.as_str()) {
                policy.allow_read(path);
            }
        }
        (BlueprintDraft::new(blueprint.clone()), policy, namespace)
    });
    let mounted = match (candidate, &restricted) {
        (_, Some((draft, policy, namespace))) => {
            mount.namespace = Some(namespace.clone());
            match draft.mount_with_tags(&mut tree, &mut store, entry, mount, policy, tags) {
                Ok(mounted) => Ok(mounted),
                Err(issues) => {
                    for issue in issues {
                        report.fail(Phase::Mount, "draft_validation", issue.to_string(), None);
                    }
                    return Ok(None);
                }
            }
        }
        (Candidate::Source(_) | Candidate::Project { .. }, None) => {
            compiled.mount(&mut tree, &mut store, entry, mount)
        }
        #[cfg(test)]
        (
            Candidate::Draft {
                draft,
                policy,
                namespace,
            },
            None,
        ) => {
            mount.namespace.clone_from(namespace);
            match draft.mount_with_tags(&mut tree, &mut store, entry, mount, policy, tags) {
                Ok(mounted) => Ok(mounted),
                Err(issues) => {
                    for issue in issues {
                        report.fail(Phase::Mount, "draft_validation", issue.to_string(), None);
                    }
                    return Ok(None);
                }
            }
        }
    };
    let mut mounted = match mounted.and_then(|mounted| {
        if let Some(stress) = &stress
            && let Some(synthesis) = &mut report.synthesis
        {
            synthesis
                .limits
                .extend(stress.install_local_state(&mounted, &mut store));
        }
        base.attach(&mut tree, &mut store, &mounted)?;
        Ok(mounted)
    }) {
        Ok(mounted) => mounted,
        Err(error) => {
            if !seats::report_unmapped(report, candidate, &options.input_roles, &error) {
                report.blueprint_error(Phase::Mount, &error, tags);
            }
            return Ok(None);
        }
    };

    let mut text = fixture::text_cache();
    let work = report
        .metrics
        .as_ref()
        .map(|_| FrameWork::start(&mut tree, &mut text));
    let mut paint_cache = PaintCache::new();
    let skin_suite = matches!(mode, RenderMode::SkinSuite);
    let mut draw_list = DrawList::new();
    let [width, height] = viewport.size();
    let surface = UiSurface::Offscreen {
        width,
        height,
        scale_factor: options.scale,
    };
    let root = mounted.root();
    let _ = tree.node_mut(root).map(|mut node| {
        node.edit_style(|style| {
            style.width = fret_core::layout::Length::Percent(100.0);
            style.height = fret_core::layout::Length::Percent(100.0);
            style.flex_direction = fret_core::layout::FlexDirection::Column;
            style.align_items = fret_core::layout::AlignItems::START;
        })
    });
    let input = SurfaceFrameInput::new(root, viewport, options.scale, fixture.step_seconds())
        .for_surface(surface);
    let mut probe = probe::PreviewProbe {
        runtime: SurfaceFrame::new(
            &mut tree,
            &mut store,
            &mut text,
            &mut paint_cache,
            &mut draw_list,
        ),
        base: &mut base,
        mounted: &mut mounted,
        input,
        work,
        seat: SeatId::PRIMARY,
    };
    let settled = probe.settle(warmup);
    report.record_work(&mut probe, WorkStage::Resting);
    let settled = match settled {
        Ok(samples) => samples,
        Err(error) => {
            report.blueprint_error(Phase::Mount, &error, tags);
            return Ok(None);
        }
    };
    let mut renderer_warm = settled.idle.is_quiet();
    report.fixture.sampled_frames = settled.sampled_frames;
    report.record_oracle(settled.wake);
    if let Some(key) = &options.resting_border {
        if let Some(finding) = probe.node_for_key(key).and_then(|node| {
            oracle::inspect_resting_border(probe.runtime.tree(), node, Color::TRANSPARENT)
        }) {
            report.record_oracle(finding);
        } else {
            report.oracle.cannot_satisfy(
                vec!["resting_border".into()],
                "The requested node must have a painted resting border",
            );
        }
    }
    let probes_focus =
        !options.layout_only && (options.focus.is_some() || options.probe_first_focus);
    let mut public_paint = PaintCache::new();
    let mut public_draw = DrawList::new();
    let mut public_extracted = probes_focus || (report.metrics.is_some() && renderer_warm);
    if public_extracted {
        probe.extract_public(&mut public_paint, &mut public_draw);
    }
    if renderer_warm && !options.layout_only {
        report.inspect_resting(&mut probe, &public_draw);
    }
    let mut focus_sample = None;
    if probes_focus {
        let baseline = oracle::FocusBaseline::capture_with_dpi(
            probe.runtime.tree(),
            probe.runtime.tree().node_ids(),
            options.scale,
        );
        public_extracted = false;
        let focused = match probe.focus(options.focus.as_deref()) {
            Ok(focused) => focused,
            Err(error) => {
                report.blueprint_error(Phase::Mount, &error, tags);
                return Ok(None);
            }
        };
        let focus_settlement = if focused || report.metrics.is_some() {
            let settled = probe.settle(warmup);
            report.record_work(&mut probe, WorkStage::Focus);
            let settled = match settled {
                Ok(samples) => samples,
                Err(error) => {
                    report.blueprint_error(Phase::Mount, &error, tags);
                    return Ok(None);
                }
            };
            renderer_warm = settled.idle.is_quiet();
            Some(settled)
        } else {
            None
        };
        if let Some(settled) = focus_settlement.filter(|_| focused) {
            report.fixture.sampled_frames = settled.sampled_frames;
            let tree = probe.runtime.tree();
            let key = tree
                .focused_for_seat(probe.seat)
                .and_then(|node| oracle::public_key(tree, node))
                .filter(|&key| options.focus.as_deref() == Some(key));
            let repro = report.fixture.oracle_repro().with_steps(vec![
                key.map_or_else(
                    || "Move keyboard focus using Tab".into(),
                    |key| format!("Move keyboard focus to {key:?} using Tab"),
                ),
                "Advance the surface to settlement".into(),
            ]);
            let finding = settled.wake;
            report.record_oracle(finding.with_repro(repro.clone()));
            focus_sample = Some((baseline, std::mem::take(&mut public_draw), repro));
        } else if options.focus.is_some() {
            report.oracle.cannot_satisfy(
                vec!["keyboard_focus".into(), "focus_indicator".into()],
                "The requested focus target could not receive keyboard focus",
            );
        }
    }
    if focus_sample.is_some() {
        public_paint.enable_damage_tracking();
    }
    if !public_extracted && !options.layout_only && (!skin_suite || focus_sample.is_some()) {
        probe.extract_public(&mut public_paint, &mut public_draw);
    }
    if let Some((baseline, resting_draw, repro)) = focus_sample {
        if let Some(finding) = oracle::inspect_focus(
            probe.runtime.tree(),
            (root, probe.seat),
            Rect::new(0.0, 0.0, width, height),
            &baseline,
            &public_paint,
            Color::TRANSPARENT,
        ) {
            report.record_oracle(finding.with_repro(repro.clone()));
        }
        if let Some(finding) = oracle::inspect_drawlist_focus(
            probe.runtime.tree(),
            (root, probe.seat),
            Rect::new(0.0, 0.0, width, height),
            &resting_draw,
            &public_draw,
            &public_paint,
            Color::TRANSPARENT,
        ) {
            report.record_oracle(finding.with_repro(repro));
        }
    }
    if let Err(message) = probe
        .mounted
        .validate_descriptor_parts(options.catalog.descriptors())
    {
        report.fail(Phase::Mount, "control_part", message, None);
    } else {
        report.phases.mount = Status::Passed;
    }
    let (frame_tree, frame_store, frame_text, _, frame_draw) =
        probe.runtime.reborrow().into_parts();
    if matches!(
        mode,
        RenderMode::Preview {
            text_scale: true,
            ..
        }
    ) {
        report.text_sample = Some(oracle::TextScaleSample::capture_with_authored_font_sizes(
            frame_tree,
            root,
            frame_text,
            frame_draw,
            viewport.root_font_size(),
            options.scale,
            |node| {
                probe
                    .mounted
                    .active_prop(frame_store, node, "font_size")
                    .is_some()
            },
        ));
    }
    let missing = fixture::missing_host_data(manifest, probe.mounted, frame_store, &mock);
    fixture::report_limits(report, &missing, &locale, candidate.bundle());
    let file_uris = candidate.source_uris();
    let locations = inspect::collect_layout(
        report,
        frame_tree,
        frame_store,
        probe.mounted,
        probe.base,
        frame_text,
        inspect::LayoutFixture {
            blueprint,
            catalog: &options.catalog,
            file_uris: &file_uris,
            draw: frame_draw,
            bundle: candidate.bundle(),
            root_font_size: viewport.root_font_size(),
            text_scale: options.text_scale,
            audit_bounds: options.audit.then(|| Rect::new(0.0, 0.0, width, height)),
            check_contrast: !options.layout_only,
            high_contrast: matches!(options.theme, PreviewTheme::HighContrast),
        },
    );
    if options.layout_only {
        report.limit(PIXEL_PHASE, "layout_only", "rasterization", None);
        return Ok(None);
    }
    for finding in oracle::inspect_geometry(probe.runtime.tree(), root, probe.base) {
        report.record_oracle(finding);
    }
    for finding in oracle::inspect_long_overlay_scrollability(
        probe.runtime.tree(),
        root,
        probe.base,
        Rect::new(0.0, 0.0, width, height),
        2,
    ) {
        report.record_oracle(finding);
    }
    if let RenderMode::Preview { unscaled, .. } = mode
        && options.text_scale == 2.0
    {
        if let (Some(unscaled), Some(scaled)) = (unscaled, report.text_sample.take()) {
            let layout_failures = report
                .issues
                .iter()
                .filter(|issue| issue.phase == Phase::Layout)
                .count();
            let finding = oracle::inspect_text_scale(unscaled, &scaled, layout_failures);
            let mut repro = report.fixture.oracle_repro();
            repro.push_step("Present a separate 1× control fixture before checking 2×".into());
            report.record_oracle(finding.with_repro(repro));
        } else {
            report.oracle.limit(
                oracle::CoverageLimit::SurfaceUnavailable,
                "The 1× control fixture could not be presented for comparison",
            );
        }
    }
    let mut accessibility = Accessibility::default();
    accessibility.set_active(true);
    let target = GraftTarget::new(TreeId::ROOT, f64::from(options.scale));
    let (frame_tree, frame_store, frame_text, _, _) = probe.runtime.reborrow().into_parts();
    let updates = accessibility.update(frame_tree, root, frame_text, target);
    inspect::collect_accessibility(
        report,
        frame_tree,
        &locations,
        inspect::NameBindings {
            store: frame_store,
            mounted: probe.mounted,
            missing: &missing,
        },
        &accessibility,
        &updates,
    );
    if skin_suite {
        interaction::inspect(
            report,
            &mut probe,
            &locations,
            accessibility,
            target,
            updates,
        );
        report.record_work(&mut probe, WorkStage::Interaction);
        report.limit(PIXEL_PHASE, "headless_suite", "rasterization", None);
        return Ok(None);
    }
    if options.overlay {
        let marks = oracle::overlay_marks(
            report.oracle.findings(),
            report.fixture.pixel_size,
            options.scale,
        );
        oracle::append_overlay(&mut public_draw, &marks, options.scale);
        report.overlay = Some(marks);
    }
    let png = pixels::capture(
        report,
        surface,
        &mut public_draw,
        probe.runtime.text_mut(),
        options.png,
        renderer_warm,
    );
    if patch_mount.is_none() && (options.check_interactive || options.audit) {
        interaction::inspect_preview_oracles(report, &mut probe);
        report.record_work(&mut probe, WorkStage::Interaction);
    }
    if let Some(patch_mount) = patch_mount {
        if probe.work.is_some() {
            tree.set_observer(None);
        }
        *patch_mount = Some(PatchPreview::new(tree, store, mounted));
    }
    Ok(png)
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    run_with_defaults(args, false)
}

pub(super) fn run_with_defaults(
    mut args: impl Iterator<Item = OsString>,
    skin_check: bool,
) -> CliResult<bool> {
    let mut options = PreviewOptions {
        probe_first_focus: skin_check,
        ..PreviewOptions::default()
    };
    let mut sources = Sources::default();
    let mut input = None;
    let mut output = None;
    let mut data = None;
    let mut check = skin_check;
    let mut inspect = false;
    let mut json = false;
    let mut suite = None;
    while let Some(arg) = args.next() {
        let mut value = || next(&mut args, &arg);
        match arg.to_str() {
            Some("-h" | "--help") => {
                if skin_check {
                    println!("{}", crate::skin::USAGE);
                }
                println!("{USAGE}");
                return Ok(true);
            }
            Some("--root" | "--package" | "--builtin" | "--catalog") => {
                source_option(&mut sources, &arg, &mut args)?;
            }
            Some("--entry") => set_once(&mut options.entry, utf8(value()?)?, "--entry")?,
            Some("-o" | "--output" | "--out") => {
                set_once(&mut output, PathBuf::from(value()?), "--output")?;
            }
            Some("--overlay") => {
                set_once(&mut output, PathBuf::from(value()?), "--overlay/--output")?;
                options.overlay = true;
                options.audit = true;
            }
            Some("--oracle") => options.audit = true,
            Some("--trace") => options.trace = true,
            Some("--data") => set_once(&mut data, PathBuf::from(value()?), "--data")?,
            Some("--input-role") => seats::insert(&mut options.input_roles, &utf8(value()?)?)?,
            Some("--check") => check = true,
            Some("--inspect") if !skin_check => inspect = true,
            Some("--suite") if skin_check => {
                let name = utf8(value()?)?;
                if name != "l1-l2" {
                    return Err("expected --suite l1-l2".into());
                }
                set_once(&mut suite, name, "--suite")?;
            }
            Some("--json") => json = true,
            Some("--rtl") => options.rtl = true,
            Some("--reduced-motion") => options.reduced_motion = true,
            Some("--reduced-transparency") => options.reduced_transparency = true,
            Some("--crisp-edges") => options.crisp_edges = true,
            Some("--coarse") => options.coarse = true,
            Some("--allow-infinite-motion") => options.allow_infinite_motion = true,
            Some("--focus-first") => options.probe_first_focus = true,
            Some("--pseudo-l10n") => options.pseudo_l10n = true,
            Some("--size") => options.size = logical_size(&utf8(value()?)?)?,
            Some("--scale") => options.scale = utf8(value()?)?.parse()?,
            Some("--text-scale") => options.text_scale = utf8(value()?)?.parse()?,
            Some("--focus") => set_once(&mut options.focus, utf8(value()?)?, "--focus")?,
            Some("--resting-border") => set_once(
                &mut options.resting_border,
                utf8(value()?)?,
                "--resting-border",
            )?,
            Some("--theme") => {
                options.theme = match utf8(value()?)?.as_str() {
                    "light" => PreviewTheme::Light,
                    "dark" => PreviewTheme::Dark,
                    "high-contrast" | "high_contrast" => PreviewTheme::HighContrast,
                    _ => return Err("expected --theme light, dark, or high-contrast".into()),
                };
            }
            Some("--backend") => {
                options.backend = match utf8(value()?)?.as_str() {
                    "cpu" => PreviewBackend::Cpu,
                    "gpu" => PreviewBackend::Gpu,
                    _ => return Err("expected --backend cpu or gpu".into()),
                };
            }
            Some("--format") => {
                json = match utf8(value()?)?.as_str() {
                    "human" => false,
                    "json" => true,
                    _ => return Err("expected --format human or json".into()),
                };
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {arg:?}").into());
            }
            _ => set_once(&mut input, PathBuf::from(arg), "input")?,
        }
    }

    if !skin_check && options.focus.is_some() && options.probe_first_focus {
        return Err("choose either --focus <key> or --focus-first".into());
    }
    let input = input.ok_or(USAGE)?;
    options.data = data.as_deref().map(read_mock).transpose()?;
    options.png = output.is_some();
    options.check_interactive = check;
    if options.overlay && matches!(options.backend, PreviewBackend::Gpu) {
        return Err("--overlay requires --backend cpu".into());
    }
    let (mut files, input) = sources.resolve(&input)?;
    // Official libraries may reference siblings (e.g. App -> Icons). For
    // loose scenes, fill those gaps from the bundled registry. Explicit
    // mounts remain authoritative and authored manifests stay unchanged.
    if files.manifest_path().is_none()
        && sources
            .packages
            .keys()
            .any(|id| id.starts_with("@fret_ui/"))
    {
        files.enable_builtin_fallback();
    }
    options.catalog = files.catalog().clone();
    let uri = files.project_uri(&input)?;
    // Loose scenes with mounted dependencies need the same synthetic manifest
    // as check/build, including imports reached through local re-exports.
    let project = match files.compile_entry(&uri)? {
        None if files.has_standalone_dependencies(&uri) => {
            let (options, _) =
                fret_tooling::project::standalone_check_options(files.lint_overrides());
            Some(files.compile_standalone(&uri, &mut *files.provider()?, options)?)
        }
        project => project,
    };
    if suite.is_some() {
        if options.png || matches!(options.backend, PreviewBackend::Gpu) {
            return Err(
                "--suite l1-l2 requires headless checking without --output or --backend gpu".into(),
            );
        }
        options.probe_first_focus = false;
        let mut provider = files.into_provider()?;
        return crate::skin::check_suite(&mut *provider, &uri, project.as_ref(), &options, json);
    }
    let baseline = if check {
        load_audit_baseline(&files, &uri)?
    } else {
        None
    };
    let mut provider = files.into_provider()?;
    let PreviewResult { mut report, png } = match project.as_ref() {
        Some(project) => preview_project(&mut *provider, &uri, project, &options)?,
        None => preview_uri(&mut *provider, &uri, &options)?,
    };
    if let Some((baseline, file, today)) = baseline {
        report.apply_baseline(&baseline, &file, today);
    }
    let missing_png = output.is_some() && png.is_none();
    if let Some(path) = output {
        if let Some(bytes) = png {
            fs::write(path, bytes)?;
        } else {
            report.issues.push(Issue {
                phase: Phase::Pixels,
                kind: "png_unavailable",
                message: "Requested PNG was not produced. Resolve the reported static, mount, or renderer issues and retry".into(),
                node: None,
                oracle: false,
                waived: false,
            });
        }
    }
    let mut stdout = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else {
        report.write_text(&mut stdout)?;
        if inspect {
            for node in report.layout.values() {
                writeln!(stdout, "{}", node.location)?;
            }
        }
    }
    let passed = if check {
        !report.has_failures()
    } else {
        !report.phases.cannot_preview()
    };
    Ok(passed && !missing_png && report.phases.mount != Status::Limited)
}

pub(super) fn load_audit_baseline(
    files: &crate::files::Files,
    uri: &AssetUri,
) -> CliResult<Option<(AuditBaseline, String, AuditDate)>> {
    let Some(path) = files.disk_path(uri) else {
        return Ok(None);
    };
    let Ok(relative) = path.strip_prefix(files.root()) else {
        return Ok(None);
    };
    let Some(file) = relative.to_str() else {
        return Ok(None);
    };
    let path = files.root().join(AUDIT_BASELINE_FILE_NAME);
    let bytes = match crate::files::read_source(files.root(), &path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{AUDIT_BASELINE_FILE_NAME}: {error}").into()),
    };
    let baseline = AuditBaseline::parse(std::str::from_utf8(&bytes)?)
        .map_err(|error| format!("{AUDIT_BASELINE_FILE_NAME}: {error}"))?;
    let today = AuditDate::from_unix_days(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 86_400,
    )?;
    Ok(Some((
        baseline,
        file.replace(std::path::MAIN_SEPARATOR, "/"),
        today,
    )))
}

pub(super) fn read_mock(path: &Path) -> CliResult<Value> {
    let file = fs::File::open(path)?;
    serde_json::from_reader(io::BufReader::new(file))
        .map_err(|error| format!("{}: {error}", path.display()).into())
}

pub(super) fn logical_size(input: &str) -> CliResult<[u32; 2]> {
    let (width, height) = input
        .split_once('x')
        .ok_or("expected --size WIDTHxHEIGHT")?;
    Ok([width.parse()?, height.parse()?])
}

#[cfg(test)]
mod tests {
    use fret_core::text::TextContent;
    use fret_data::{
        asset::{AssetBytes, MemoryAssetProvider},
        parse_blueprint,
    };
    use fret_tooling::{Source, SourceOverlay};
    use serde_json::json;

    use super::*;

    #[test]
    fn lexical_theme_switches_background_and_text_tokens() {
        let blueprint = parse_blueprint(
            r#"@fret(1)
tokens Palette {
    background: Color = #121212
    foreground: Color = #f5f5f5
}
theme light for Palette {
    background = #fafafa
    foreground = #1f1f1f
}
theme contrast for Palette {
    background = #000
    foreground = #fff
}
component Stage() {
    col(bg: $Palette.background) { text("Last action: None", color: $Palette.foreground) }
}
export component Light() {
    col @theme(apply: light) { Stage() }
}
export component Dark() {
    col @theme(apply: $env.prefers_high_contrast ? contrast : Palette) { Stage() }
}
"#,
        )
        .unwrap();
        let compiled = blueprint
            .compile(PreviewOptions::default().catalog.tags())
            .unwrap();
        let viewport = ViewportMetrics::new([720.0, 760.0]);
        for (theme, entry, background, text) in [
            (PreviewTheme::Light, "Light", "#FAFAFA", "#1F1F1F"),
            (PreviewTheme::Dark, "Dark", "#121212", "#F5F5F5"),
            (PreviewTheme::HighContrast, "Dark", "#000000", "#FFFFFF"),
        ] {
            let options = PreviewOptions {
                theme,
                size: [720, 760],
                ..PreviewOptions::default()
            };
            let fixture = Fixture::new(&options).unwrap();
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let _mounted = compiled
                .mount(
                    &mut tree,
                    &mut store,
                    entry,
                    MountOptions::default().with(|options| {
                        options.environment =
                            EnvironmentScope::Initial(fixture.environment(viewport))
                    }),
                )
                .unwrap();
            let caption = tree.node_ids().find(|&node| {
                matches!(tree.text_content(node), Some(TextContent::Plain(label)) if label.starts_with("Last action:"))
            }).unwrap();
            let stage = tree.parent(caption).unwrap();
            assert_eq!(
                tree.style(stage).unwrap().background,
                Color::from_hex(background).unwrap(),
                "{theme:?}"
            );
            assert_eq!(
                tree.style(caption).unwrap().text_color,
                Color::from_hex(text).unwrap(),
                "{theme:?}"
            );
        }
    }

    #[test]
    fn preview_diff_tracks_overlay_geometry_and_names_without_publishing() {
        let mut assets = MemoryAssetProvider::default();
        let uri = AssetUri::new("main.fret").unwrap();
        assets
            .insert(
                uri.as_str(),
                AssetBytes::Static(
                    br#"@fret(1)
            import { Caption } from "./caption.fret"
            export component Main() { Caption() }
        "#,
                ),
            )
            .unwrap();
        let caption = "caption.fret";
        let original = assets
            .insert(
                caption,
                AssetBytes::Static(
                    br#"@fret(1)
            export component Caption() { text &caption("Before", key: "caption", w: 72px, h: 24px) }
        "#,
                ),
            )
            .unwrap();
        let options = PreviewOptions {
            size: [128, 64],
            ..PreviewOptions::default()
        };
        let before = preview_uri(&mut assets, &uri, &options).unwrap().report;
        let sources = BTreeMap::from([(
            caption.into(),
            Source::new(
                caption,
                r#"@fret(1)

export component Caption() {
    text &caption("After", key: "caption", w: 96px, h: 24px)
}
"#,
            ),
        )]);
        let after = preview_uri(
            &mut SourceOverlay::new(&mut assets, &sources),
            &uri,
            &options,
        )
        .unwrap()
        .report;
        assert!(!before.has_failures(), "{before:#?}");
        assert!(!after.has_failures(), "{after:#?}");
        let changes = serde_json::to_value(diff(&before, &after)).unwrap();
        let geometry = changes["layout"].as_array().unwrap();
        let caption_change = geometry
            .iter()
            .find(|change| change["before"]["key"] == "caption")
            .unwrap();
        assert_eq!(caption_change["before"]["rect"]["width"], 72.0);
        assert_eq!(caption_change["after"]["rect"]["width"], 96.0);
        let semantics = changes["semantics"].as_array().unwrap();
        assert_eq!(semantics.len(), 1, "{changes}");
        assert_eq!(semantics[0]["node"], caption_change["node"]);
        assert_eq!(semantics[0]["before"]["name"], "Before");
        assert_eq!(semantics[0]["after"]["name"], "After");
        assert_eq!(assets.revision(caption), Some(original));
        let fresh = preview_uri(&mut assets, &uri, &options).unwrap().report;
        assert_eq!(
            serde_json::to_value(diff(&before, &fresh)).unwrap(),
            json!({"layout": [], "semantics": []})
        );
    }

    #[test]
    fn preview_draft_does_not_substitute_a_trusted_mount_for_a_sandbox() {
        let mut assets = MemoryAssetProvider::default();
        let uri = AssetUri::new("draft.fret").unwrap();
        let draft = BlueprintDraft::new(
            parse_blueprint(
                r#"@fret(1)

extern readonly host_visible: Bool = "host.visible"
export component Main() {
    row(w: 96dp, h: 24dp) {
        if host_visible { row(w: 16dp, h: 16dp, bg: #fff) }
    }
}
"#,
            )
            .unwrap(),
        );
        let options = PreviewOptions {
            size: [128, 64],
            data: Some(json!({"host.visible": true})),
            png: true,
            ..PreviewOptions::default()
        };
        let namespace = MountId("ai.preview".into());
        let mut policy = SandboxPolicy::for_mount(namespace.clone());
        let denied = preview_draft(
            &mut assets,
            &uri,
            &draft,
            &options,
            &policy,
            Some(namespace.clone()),
        )
        .unwrap();
        assert_eq!(
            denied.report.phases.static_check,
            Status::Passed,
            "{denied:#?}"
        );
        assert_eq!(denied.report.phases.mount, Status::Failed, "{denied:#?}");
        assert!(
            denied.report.issues.iter().any(|issue| {
                issue.kind == "draft_validation"
                    && issue
                        .message
                        .contains("path `host.visible` is not accessible")
            }),
            "{denied:#?}"
        );
        assert!(denied.png.is_none());
        policy.allow_read("host.visible");
        let permitted = preview_draft(
            &mut assets,
            &uri,
            &draft,
            &options,
            &policy,
            Some(namespace.clone()),
        )
        .unwrap();
        assert_eq!(
            permitted.report.phases.mount,
            Status::Passed,
            "{permitted:#?}"
        );
        assert!(permitted.png.is_some());
        assert_eq!(assets.revision(uri.as_str()), None);
    }

    #[test]
    fn prepared_standalone_layout_only_skips_cpu_framebuffer_and_detects_layout_issues() {
        let mut assets = MemoryAssetProvider::default();
        let uri = AssetUri::new("matrix.fret").unwrap();
        assets
            .insert(
                uri.as_str(),
                AssetBytes::Static(
                    br#"@fret(1)
export component Main() {
    col(w: .fill, h: .fill) {
        text("Power cell A", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
        text("Power cell B", w: 65dp, font_size: 16px, truncate: true, max_lines: 1)
    }
}
"#,
                ),
            )
            .unwrap();
        let mut options = PreviewOptions {
            audit: true,
            layout_only: true,
            ..PreviewOptions::default()
        };
        let prepared = prepare_uri(&mut assets, &uri, &options).unwrap();
        for [width, height] in [[1280, 800], [1920, 1080]] {
            options.size = [width, height];
            options.scale = 2.0;
            let result = prepared.render(&options).unwrap();
            assert!(result.png.is_none());
            assert!(
                result.report.cpu.is_none(),
                "layout_only path must skip CPU RGBA framebuffer allocation"
            );
            assert_eq!(result.report.phases.mount, Status::Passed);
            assert_eq!(result.report.phases.pixels, Status::Limited);
            assert!(result.report.layout_coverage_limits().is_empty());
            assert!(
                result.report.oracle.findings().iter().any(|finding| {
                    finding.rule_id() == fret_tooling::oracle::SIBLING_TRUNCATION_COLLISION_RULE
                }),
                "{:#?}",
                result.report.oracle.findings()
            );
        }
    }
}
