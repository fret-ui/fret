use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde_json::json;

use super::CliResult;

pub(super) const USAGE: &str = "Usage: fret skill list [--format human|json]
       fret skill export <name|--all> --out <dir> [--force] [--check]";

struct Skill {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const SKILLS: &[Skill] = &[
    Skill {
        name: "fret-authoring",
        files: &[
            (
                "references/best-practices.md",
                include_str!("../skills/fret-authoring/references/best-practices.md"),
            ),
            (
                "references/ebnf-quickref.md",
                include_str!("../skills/fret-authoring/references/ebnf-quickref.md"),
            ),
            (
                "references/figma-mcp-workflow.md",
                include_str!("../skills/fret-authoring/references/figma-mcp-workflow.md"),
            ),
            (
                "references/recipes.md",
                include_str!("../skills/fret-authoring/references/recipes.md"),
            ),
            (
                "SKILL.md",
                include_str!("../skills/fret-authoring/SKILL.md"),
            ),
        ],
    },
    Skill {
        name: "fret-component-craft",
        files: &[
            (
                "references/app-nova-polish.md",
                include_str!("../skills/fret-component-craft/references/app-nova-polish.md"),
            ),
            (
                "references/compound-design-traps.md",
                include_str!("../skills/fret-component-craft/references/compound-design-traps.md"),
            ),
            (
                "references/craft-checklist.md",
                include_str!("../skills/fret-component-craft/references/craft-checklist.md"),
            ),
            (
                "references/dsl-patterns.md",
                include_str!("../skills/fret-component-craft/references/dsl-patterns.md"),
            ),
            (
                "references/infra-capabilities.md",
                include_str!("../skills/fret-component-craft/references/infra-capabilities.md"),
            ),
            (
                "references/studio-game-polish.md",
                include_str!("../skills/fret-component-craft/references/studio-game-polish.md"),
            ),
            (
                "SKILL.md",
                include_str!("../skills/fret-component-craft/SKILL.md"),
            ),
        ],
    },
];

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("list") => {
            let format = match args.next() {
                None => OsString::from("human"),
                Some(flag) if flag == "--format" => args.next().ok_or(USAGE)?,
                _ => return Err(USAGE.into()),
            };
            if args.next().is_some() {
                return Err(USAGE.into());
            }
            match format.to_str() {
                Some("json") => {
                    let rows: Vec<_> = SKILLS
                        .iter()
                        .map(|s| json!({"name": s.name, "file_count": s.files.len()}))
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&rows)?);
                }
                Some("human") => {
                    for skill in SKILLS {
                        println!("{} ({} files)", skill.name, skill.files.len());
                    }
                }
                _ => return Err(USAGE.into()),
            }
            Ok(true)
        }
        Some("export") => {
            let (mut out, mut selection) = (None, None);
            let (mut force, mut check) = (false, false);
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--force") => force = true,
                    Some("--check") => check = true,
                    Some("--out") if out.is_none() => {
                        let path = args.next().ok_or(USAGE)?;
                        if path.is_empty() || path.to_string_lossy().starts_with("--") {
                            return Err(USAGE.into());
                        }
                        out = Some(PathBuf::from(path));
                    }
                    Some("--all") if selection.is_none() => selection = Some(SKILLS),
                    Some(name) if selection.is_none() => {
                        let skill = SKILLS
                            .iter()
                            .find(|s| s.name == name)
                            .ok_or_else(|| format!("unknown skill {name:?}\n{USAGE}"))?;
                        selection = Some(std::slice::from_ref(skill));
                    }
                    _ => return Err(USAGE.into()),
                }
            }
            export(selection.ok_or(USAGE)?, &out.ok_or(USAGE)?, force, check)
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            Ok(true)
        }
        _ => Err(USAGE.into()),
    }
}

fn export(skills: &[Skill], out: &Path, force: bool, check: bool) -> CliResult<bool> {
    // Inspect the entire selection before creating directories or replacing files.
    let mut pending = Vec::new();
    let mut clean = true;
    for skill in skills {
        let root = out.join(skill.name);
        for &(file, text) in skill.files {
            let path = root.join(file);
            for entry in path.ancestors().take_while(|p| *p != out) {
                if entry.is_symlink() {
                    return Err(format!("refusing symbolic link {}", entry.display()).into());
                }
            }
            let modified = match fs::read(&path) {
                Ok(bytes) if bytes == text.as_bytes() => continue,
                Ok(_) => true,
                Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                Err(err) => return Err(format!("{}: {err}", path.display()).into()),
            };
            if check || (modified && !force) {
                let reason = if !modified {
                    "missing"
                } else if check {
                    "modified"
                } else {
                    "modified (use --force to replace)"
                };
                eprintln!("{reason}: {}", path.display());
                clean = false;
            }
            pending.push((path, text));
        }
    }
    if check || !clean {
        return Ok(clean);
    }
    for (path, text) in pending {
        let dir = path.parent().expect("skill files have a parent");
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(text.as_bytes())?;
        if force {
            tmp.persist(path)?;
        } else {
            tmp.persist_noclobber(path)?;
        }
    }
    Ok(true)
}
