use fret_tooling::project::{BUILTIN_LINT_RULES, LintLevel, find_lint_rule, suggest_lint};
use serde_json::json;

use crate::{CliResult, check::Format};

pub(super) enum Discovery {
    List,
    Explain(String),
}

pub(super) fn parse_flag(flag: &str) -> Option<(LintLevel, Option<&str>)> {
    if let Some(level) = level(flag) {
        return Some((level, None));
    }
    let (prefix, rest) = flag.split_at_checked(2)?;
    Some((level(prefix)?, Some(rest.strip_prefix('=').unwrap_or(rest))))
}

fn level(flag: &str) -> Option<LintLevel> {
    match flag {
        "-A" | "--allow" => Some(LintLevel::Allow),
        "-W" | "--warn" => Some(LintLevel::Warn),
        "-D" | "--deny" => Some(LintLevel::Deny),
        "-F" | "--forbid" => Some(LintLevel::Forbid),
        _ => None,
    }
}

pub(super) fn discover(query: Discovery, format: Format) -> CliResult<bool> {
    if matches!(format, Format::Sarif) {
        return Err("--list-lints and --explain support human or json format".into());
    }
    let json = matches!(format, Format::Json);
    match query {
        Discovery::List => {
            let mut rules = BUILTIN_LINT_RULES.to_vec();
            rules.sort_by_key(|rule| (rule.group().as_str(), rule.name()));
            if json {
                let items: Vec<_> = rules
                    .iter()
                    .map(|r| {
                        json!({
                            "name": r.name(),
                            "group": r.group(),
                            "default_level": r.default_level(),
                            "summary": r.summary(),
                            "rule_url": r.doc_url(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else {
                println!("{:<12} {:<44} {:<8} Summary", "Group", "Lint", "Default");
                for rule in rules {
                    println!(
                        "{:<12} {:<44} {:<8} {}",
                        rule.group().as_str(),
                        rule.name(),
                        rule.default_level().as_str(),
                        rule.summary()
                    );
                }
            }
        }
        Discovery::Explain(name) => {
            let Some(rule) = find_lint_rule(&name) else {
                let suggestion = suggest_lint(&name, false).ok_or("empty lint registry")?;
                let message = format!("unknown lint `{name}`. Did you mean `{suggestion}`?");
                if json {
                    println!("{}", json!({"error": message, "suggestion": suggestion}));
                } else {
                    eprintln!("{message}");
                }
                return Ok(false);
            };
            let doc = rule.explanation().ok_or("missing lint explanation")?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "name": rule.name(),
                        "group": rule.group(),
                        "default_level": rule.default_level(),
                        "summary": rule.summary(),
                        "rule_url": rule.doc_url(),
                        "rationale": doc.rationale,
                        "bad": doc.bad,
                        "good": doc.good,
                        "fix": doc.fix
                    }))?
                );
            } else {
                println!(
                    "{}\nGroup: {}\nDefault: {}\nDocs: {}\n\n{}\n\nBad\n{}\n\nGood\n{}\n\nFix: {}",
                    rule.name(),
                    rule.group().as_str(),
                    rule.default_level().as_str(),
                    rule.doc_url(),
                    doc.rationale,
                    doc.bad,
                    doc.good,
                    doc.fix
                );
            }
        }
    }
    Ok(true)
}
