//! Shared resolution for ordered command-line flags and priority-sorted manifest entries.
use super::{
    BUILTIN_LINT_RULES, CompilerDiagnostic, LintGroup, LintLevel, LintSetting, ResolvedLintConfig,
    canonical_name, find_lint_rule, is_hard_error_code,
};

/// Suggest the closest registered spelling, optionally including group names.
pub fn suggest_lint(input: &str, groups: bool) -> Option<&'static str> {
    let input = canonical_name(input);
    let names = BUILTIN_LINT_RULES.iter().map(|r| r.name);
    let group_names = BUILTIN_LINT_RULES
        .iter()
        .map(|r| r.group.as_str())
        .chain(["warnings"]);
    names
        .chain(group_names.filter(|_| groups))
        .min_by_key(|name| {
            // Lint identifiers are ASCII. Keep one row, bounded by the built-in spelling.
            let mut row: Vec<_> = (0..=name.len()).collect();
            for byte in input.bytes().take(128) {
                let mut diagonal = row[0];
                row[0] += 1;
                for (i, candidate) in name.bytes().enumerate() {
                    let cost = diagonal + usize::from(byte != candidate);
                    diagonal = row[i + 1];
                    row[i + 1] = cost.min(1 + diagonal.min(row[i]));
                }
            }
            (row[name.len()], !name.starts_with(input.as_ref()))
        })
}

impl ResolvedLintConfig {
    /// Apply ordered CLI settings above all manifest priorities and report invalid flags.
    pub fn apply_overrides(
        &mut self,
        flags: &[(String, LintLevel)],
        path: &str,
    ) -> Vec<CompilerDiagnostic> {
        self.configure([], flags, path, false)
    }

    pub(crate) fn configure<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (&'a str, LintSetting)>,
        flags: &[(String, LintLevel)],
        path: &str,
        workspace: bool,
    ) -> Vec<CompilerDiagnostic> {
        let mut diagnostics = Vec::new();
        let mut pending = Vec::new();
        let package_flags = if workspace { &[][..] } else { flags };
        let settings = entries
            .into_iter()
            .map(|(key, setting)| (key, setting, false))
            .chain(package_flags.iter().map(|(key, level)| {
                (
                    key.as_str(),
                    LintSetting {
                        level: *level,
                        priority: i32::MAX,
                    },
                    true,
                )
            }));
        let mut warnings = std::collections::BTreeSet::new();
        for (key, setting, cli) in settings {
            let level = setting.level;
            let group = LintGroup::from_name(key);
            let rule = find_lint_rule(key);
            if is_hard_error_code(key) {
                diagnostics.push(CompilerDiagnostic::error(
                    "E608",
                    path,
                    None,
                    format!("hard error code `{key}` cannot be configured or disabled in [lints]"),
                ));
                continue;
            }
            if group.is_none() && rule.is_none() && key != "warnings" {
                let suggestion = suggest_lint(key, true).unwrap_or("warnings");
                pending.push((
                    "unknown_lint",
                    format!("unknown lint or lint group `{key}`. Did you mean `{suggestion}`?"),
                ));
                continue;
            }
            let members: Vec<_> = BUILTIN_LINT_RULES
                .iter()
                .filter(|spec| {
                    if key == "warnings" {
                        return warnings.contains(spec.name)
                            || self.effective_level(spec.name) == Some(LintLevel::Warn);
                    }
                    group == Some(spec.group) || rule == Some(*spec)
                })
                .map(|spec| spec.name)
                .collect();
            if level != LintLevel::Forbid
                && let Some(forbidden) = members
                    .iter()
                    .find(|name| self.effective_level(name) == Some(LintLevel::Forbid))
            {
                diagnostics.push(CompilerDiagnostic::error(
                    "E608",
                    path,
                    None,
                    format!(
                        "cannot weaken forbidden lint `{forbidden}` with `{key}` set to `{}`",
                        level.as_str()
                    ),
                ));
                if cli {
                    continue;
                }
            }
            if !members.is_empty()
                && members
                    .iter()
                    .all(|name| self.effective_level(name) == Some(level))
            {
                pending.push((
                    "useless_lint_override",
                    format!("lint setting `{key}` is already `{}`", level.as_str()),
                ));
            }
            if cli || key == "warnings" {
                for name in members {
                    self.set_rule(name, setting);
                    if key == "warnings" {
                        warnings.insert(name);
                    } else {
                        warnings.remove(name);
                    }
                }
            }
            if !cli {
                if let Some(group) = group {
                    self.set_group(group, setting);
                } else if let Some(rule) = rule {
                    self.set_rule(rule.name, setting);
                }
            }
        }
        // Resolve meta-lints after the whole table so key ordering cannot hide a typo.
        let mut workspace_levels;
        let levels = if workspace && !pending.is_empty() && !flags.is_empty() {
            // Only relevel diagnostics here. Members inherit the original settings
            // and apply their flags once, after opting in to workspace inheritance.
            workspace_levels = self.clone();
            workspace_levels.apply_overrides(flags, path);
            &workspace_levels
        } else {
            &*self
        };
        diagnostics.extend(pending.into_iter().filter_map(|(rule, message)| {
            CompilerDiagnostic::from_lint(levels, rule, path, None, message)
        }));
        diagnostics
    }
}
