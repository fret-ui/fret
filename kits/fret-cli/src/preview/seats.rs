use std::collections::{BTreeMap, btree_map::Entry};

use fret_core::SeatId;
use fret_data::BlueprintError;
use fret_tooling::{
    ByteSpan, Diagnostic,
    syntax::{
        BuiltinDirective,
        ast::{self, AstNode},
    },
};

use super::{Candidate, CliResult, PreviewReport, Status, source_module};

pub(super) fn insert(roles: &mut BTreeMap<String, SeatId>, value: &str) -> CliResult<()> {
    let invalid = || {
        format!(
            "invalid --input-role {value:?}; expected role=seat with a seat number from 0 to {}",
            u32::MAX
        )
    };
    let (role, seat) = value.split_once('=').ok_or_else(invalid)?;
    let mut name = role.bytes();
    if !name
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        || !name.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(invalid().into());
    }
    let seat = seat.parse::<u32>().map_err(|_| invalid())?;
    match roles.entry(role.into()) {
        Entry::Vacant(entry) => {
            entry.insert(SeatId(seat));
        }
        Entry::Occupied(_) => return Err(format!("duplicate --input-role for {role:?}").into()),
    }
    Ok(())
}

pub(super) fn report_unmapped(
    report: &mut PreviewReport,
    candidate: &Candidate<'_>,
    roles: &BTreeMap<String, SeatId>,
    error: &BlueprintError,
) -> bool {
    if !error.message.contains("unknown input seat role") {
        return false;
    }
    let file_uris = candidate.source_uris();
    let before = report.diagnostics.len();
    for (file, snapshot) in candidate.source().source_snapshots.iter().enumerate() {
        let Ok(source) = std::str::from_utf8(snapshot.bytes()) else {
            continue;
        };
        let Some(module) = source_module(source) else {
            continue;
        };
        for directive in module
            .syntax()
            .descendants()
            .filter_map(ast::DirectiveAttachment::cast)
        {
            if directive.builtin() != Some(BuiltinDirective::InputSeat) {
                continue;
            }
            let Some(ast::Expr::DotEnum(value)) = directive
                .payload()
                .and_then(|payload| payload.arguments().next())
                .and_then(|arg| arg.value())
            else {
                continue;
            };
            let Some(name) = value.member() else { continue };
            let role = name.text();
            if roles.contains_key(role) {
                continue;
            }
            let uri = file_uris
                .get(&(file as u32))
                .copied()
                .or_else(|| snapshot.uri().map(|uri| uri.as_str()))
                .unwrap_or(&report.uri);
            let mut diagnostic = Diagnostic::unresolved(
                uri,
                format!(
                    "unknown input seat role `{role}`. Bind it with --input-role {role}=<seat>",
                ),
            );
            let range = directive.syntax().range();
            let start = range.start as usize;
            diagnostic.code = "E205";
            diagnostic.span = ByteSpan {
                start,
                end: range.end as usize,
            };
            diagnostic.version = Some(fret_tooling::sha256(snapshot.bytes()));
            if let Some(prefix) = source.get(..start) {
                diagnostic.line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
                diagnostic.column = prefix
                    .rsplit('\n')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .count()
                    + 1;
            }
            report.diagnostics.push(diagnostic);
        }
    }
    let reported = report.diagnostics.len() != before;
    if reported {
        report.phases.mount = Status::Failed;
    }
    reported
}
