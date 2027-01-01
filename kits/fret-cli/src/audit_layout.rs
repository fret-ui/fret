use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    io::{self, Write},
    path::PathBuf,
};

use fret_tooling::{
    RelatedSpan,
    oracle::{
        BaselineEvidence, Measurements, OracleStatus, OracleVerdict, SiblingTruncationCollision,
    },
};
use serde::Serialize;

use crate::{
    CliResult,
    files::Sources,
    next,
    preview::{self, LayoutCoverageLimit, PreviewOptions, Status},
    set_once, source_option, utf8,
};

pub(super) const USAGE: &str = "Usage: fret audit-layout <source.fret> [--entry <component>] \
[--sizes WxH,... | --size WxH]... [--scales S,... | --scale S]... [--text-scale <factor>] \
[--theme light|dark|high-contrast] [--rtl] [--pseudo-l10n] [--data <mock.json>] \
[--format human|json] [--root <dir>] [--package @org/pkg=<dir>]... [--builtin] [--catalog <path>]\n\
    CPU defaults: 1280x800,1440x900,1920x1080 at 1,1.5,2";

#[derive(Clone, Copy, Serialize)]
struct Cell {
    width: u32,
    height: u32,
    scale: f32,
}

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{} @ {}x", self.width, self.height, self.scale)
    }
}

#[derive(Serialize)]
struct LimitedCell {
    #[serde(flatten)]
    cell: Cell,
    limits: Vec<LayoutCoverageLimit>,
}

#[derive(Serialize)]
struct Evidence {
    #[serde(flatten)]
    cell: Cell,
    measurements: Measurements,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncation_collision: Option<SiblingTruncationCollision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    overflow_px: Option<[f32; 4]>,
}

#[derive(Serialize)]
struct Finding {
    rule_id: String,
    verdict: OracleVerdict,
    status: OracleStatus,
    node_key: Option<String>,
    node_id: Option<fret_core::NodeId>,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline: Option<BaselineEvidence>,
    related_spans: Vec<RelatedSpan>,
    cells: Vec<Evidence>,
}

#[derive(Default, Serialize)]
struct Summary {
    tested: usize,
    passed: usize,
    failed: usize,
    limited: usize,
    unique_findings: usize,
}

#[derive(Default, Serialize)]
struct Report {
    summary: Summary,
    cells: Vec<Cell>,
    limited_cells: Vec<LimitedCell>,
    findings: Vec<Finding>,
}

impl Report {
    fn write_text(&self, out: &mut impl Write) -> io::Result<()> {
        let Summary {
            tested,
            passed,
            failed,
            limited,
            unique_findings,
        } = self.summary;
        writeln!(
            out,
            "Layout audit (CPU) — {tested} cells tested, {passed} passed, {failed} failed, {limited} limited, {unique_findings} unique findings"
        )?;
        for entry in &self.limited_cells {
            writeln!(out, "coverage-limited {}", entry.cell)?;
            for limit in &entry.limits {
                write!(out, "  {} {:?}", limit.kind, limit.resource)?;
                if let Some(code) = limit.coverage_limit {
                    write!(out, " ({code:?})")?;
                }
                if let Some(message) = &limit.message {
                    write!(out, " — {message}")?;
                }
                writeln!(out)?;
            }
        }
        for finding in &self.findings {
            write!(out, "{}", finding.rule_id)?;
            if let Some(key) = &finding.node_key {
                write!(out, " key={key:?}")?;
            } else if let Some(node) = finding.node_id {
                write!(out, " {node:?}")?;
            }
            writeln!(out, " — {}", finding.message)?;
            if let Some(baseline) = &finding.baseline {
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
            for location in &finding.related_spans {
                writeln!(
                    out,
                    "  {} [{}..{}] {}",
                    location.uri(),
                    location.span().start,
                    location.span().end,
                    location.message()
                )?;
            }
            for evidence in &finding.cells {
                write!(out, "  {}", evidence.cell)?;
                if let Some(collision) = &evidence.truncation_collision {
                    write!(out, " visible={:?}", collision.visible)?;
                }
                if let Some(overflow) = evidence.overflow_px {
                    write!(out, " overflow (left, top, right, bottom) {overflow:?}")?;
                }
                if let Measurements::Text {
                    available,
                    measured,
                    ..
                } = evidence.measurements
                {
                    write!(out, " measured {measured:?}, available {available:?}")?;
                }
                writeln!(out)?;
            }
        }
        Ok(())
    }
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    let mut options = PreviewOptions {
        audit: true,
        layout_only: true,
        ..Default::default()
    };
    let mut sources = Sources::default();
    let (mut input, mut data) = (None, None);
    let (mut sizes, mut scales) = (Vec::new(), Vec::new());
    let mut json = false;
    while let Some(arg) = args.next() {
        let mut value = || next(&mut args, &arg);
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(true);
            }
            Some("--root" | "--package" | "--builtin" | "--catalog") => {
                source_option(&mut sources, &arg, &mut args)?;
            }
            Some("--entry") => set_once(&mut options.entry, utf8(value()?)?, "--entry")?,
            Some("--data") => set_once(&mut data, PathBuf::from(value()?), "--data")?,
            Some("--rtl") => options.rtl = true,
            Some("--pseudo-l10n") => options.pseudo_l10n = true,
            Some("--text-scale") => options.text_scale = utf8(value()?)?.parse()?,
            Some("--theme") => options.theme = serde_json::from_value(utf8(value()?)?.into())?,
            Some("--size" | "--sizes") => {
                for token in utf8(value()?)?.split(',') {
                    let size = preview::logical_size(token.trim())?;
                    if !sizes.contains(&size) {
                        sizes.push(size);
                    }
                }
            }
            Some("--scale" | "--scales") => {
                for token in utf8(value()?)?.split(',') {
                    let scale = token.trim().parse::<f32>()?;
                    if !scales.contains(&scale) {
                        scales.push(scale);
                    }
                }
            }
            Some("--format") => {
                json = match utf8(value()?)?.as_str() {
                    "human" => false,
                    "json" => true,
                    _ => return Err("expected --format human or json".into()),
                }
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {arg:?}").into());
            }
            _ => set_once(&mut input, PathBuf::from(arg), "input")?,
        }
    }
    if sizes.is_empty() {
        sizes.extend([[1280, 800], [1440, 900], [1920, 1080]]);
    }
    if scales.is_empty() {
        scales.extend([1.0, 1.5, 2.0]);
    }
    let (files, input) = sources.resolve(&input.ok_or(USAGE)?)?;
    options.data = data.as_deref().map(preview::read_mock).transpose()?;
    options.catalog = files.catalog().clone();
    let uri = files.project_uri(&input)?;
    let project = files.compile_entry(&uri)?;
    let baseline = preview::load_audit_baseline(&files, &uri)?;
    let mut provider = files.into_provider()?;
    let prepared_project = project
        .as_ref()
        .map(|project| preview::prepare_project(&*provider, &uri, project, &options.catalog));
    let prepared_source = if prepared_project.is_none() {
        Some(preview::prepare_uri(&mut *provider, &uri, &options)?)
    } else {
        None
    };
    let mut report = Report::default();
    let mut groups = BTreeMap::new();
    for [width, height] in sizes {
        for &scale in &scales {
            let cell = Cell {
                width,
                height,
                scale,
            };
            options.size = [width, height];
            options.scale = scale;
            let mut result = match (&prepared_project, &prepared_source) {
                (Some(project), _) => project.render(&options)?,
                (None, Some(source)) => source.render(&options)?,
                (None, None) => unreachable!("prepared source or project is always constructed"),
            }
            .report;
            if result.phases.mount != Status::Passed {
                let mut detail = Vec::new();
                result.write_text(&mut detail)?;
                return Err(
                    format!("could not inspect {cell}\n{}", String::from_utf8(detail)?).into(),
                );
            }
            if let Some((baseline, file, today)) = &baseline {
                result.apply_baseline(baseline, file, *today);
            }
            let cell_limits = result.layout_coverage_limits();
            let limited = !cell_limits.is_empty();
            if limited {
                report.limited_cells.push(LimitedCell {
                    cell,
                    limits: cell_limits,
                });
            }
            let mut failed = false;
            for finding in result.oracle.into_findings() {
                let Some(rule) = finding.layout_rule_id() else {
                    continue;
                };
                if finding.verdict() != OracleVerdict::Fail
                    || finding.status() != OracleStatus::Enforced
                {
                    continue;
                }
                let active_waiver = finding.baseline().is_some_and(|entry| !entry.expired());
                if !active_waiver {
                    failed = true;
                }
                let rule_id = rule.to_owned();
                let truncation_collision = finding.truncation_collision().cloned();
                let node_key = finding.node_key().map(str::to_owned);
                let node_id = finding.node_id();
                let verdict = finding.verdict();
                let status = finding.status();
                let overflow_px = finding.overflow_px();
                let (message, related_spans, measurements, baseline) = finding.into_evidence();
                // Deduplicate by stable rule + participating node/source identity rather than
                // width-dependent message prose (such as truncated prefixes).
                let mut source_spans: Vec<_> = related_spans
                    .iter()
                    .map(|span| (span.uri().to_owned(), span.span().start, span.span().end))
                    .collect();
                source_spans.sort();
                source_spans.dedup();
                let key = (rule_id.clone(), node_id, node_key.clone(), source_spans);
                let group = groups.entry(key).or_insert_with(|| Finding {
                    rule_id,
                    verdict,
                    status,
                    node_key,
                    node_id,
                    message,
                    baseline,
                    related_spans,
                    cells: Vec::new(),
                });
                group.cells.push(Evidence {
                    cell,
                    measurements,
                    truncation_collision,
                    overflow_px,
                });
            }
            report.cells.push(cell);
            report.summary.failed += usize::from(failed);
            report.summary.passed += usize::from(!failed && !limited);
        }
    }
    report.findings = groups.into_values().collect();
    report.summary.tested = report.cells.len();
    report.summary.limited = report.limited_cells.len();
    report.summary.unique_findings = report.findings.len();
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else {
        report.write_text(&mut out)?;
    }
    Ok(report.summary.failed == 0 && report.limited_cells.is_empty())
}
