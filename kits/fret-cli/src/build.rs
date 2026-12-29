use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use fret_data::asset::AssetProvider;
use fret_tooling::{Severity, check_error_with_file_uris};

use crate::{
    CliResult,
    files::{PinnedDirectory, Sources, read_source},
    next, set_once, source_option,
    transaction::{self, Write},
};

pub(super) const USAGE: &str = "Usage: fret build <entry.fret|dir>... [-o|--output <ui.fretb> | --out-dir <dir>] [--jobs <N>] [--depfile <path>] [--root <dir>] [--package @org/pkg=<dir>]... [--builtin] [--catalog <path>]\n\n--depfile writes one Make rule per output in input order. Each rule lists only that output's dependencies. For Ninja, use one output per invocation.";

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    let mut sources = Sources::default();
    let mut inputs = Vec::new();
    let mut output = None;
    let mut out_dir = None;
    let mut depfile = None;
    let mut jobs = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(true);
            }
            Some("-o" | "--out" | "--output") => set_once(
                &mut output,
                PathBuf::from(next(&mut args, &arg)?),
                "--output",
            )?,
            Some("--out-dir") => set_once(
                &mut out_dir,
                PathBuf::from(next(&mut args, &arg)?),
                "--out-dir",
            )?,
            Some("--depfile") => set_once(
                &mut depfile,
                PathBuf::from(next(&mut args, &arg)?),
                "--depfile",
            )?,
            Some("--jobs") => {
                let count = next(&mut args, &arg)?
                    .to_string_lossy()
                    .parse::<std::num::NonZeroUsize>()
                    .map_err(|_| "--jobs requires a positive integer")?;
                set_once(&mut jobs, count.get(), "--jobs")?;
            }
            Some("--root" | "--package" | "--builtin" | "--catalog") => {
                source_option(&mut sources, &arg, &mut args)?
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}").into());
            }
            _ => inputs.push(PathBuf::from(arg)),
        }
    }
    if inputs.is_empty() {
        return Err(USAGE.into());
    }
    if output.is_some() && out_dir.is_some() {
        return Err("--output and --out-dir are mutually exclusive".into());
    }
    if inputs.len() > 1 && out_dir.is_none() {
        return Err("multiple inputs require --out-dir".into());
    }
    let mut seen = BTreeSet::new();
    let mut destinations = Vec::with_capacity(inputs.len());
    for input in &inputs {
        let path = if let Some(dir) = &out_dir {
            dir.join(bundle_name(&sources.input_path(input)?)?)
        } else {
            output.take().unwrap_or_else(|| PathBuf::from("ui.fretb"))
        };
        let path = lexical_path(&path);
        let target = depfile.as_ref().map(|_| escape_path(&path)).transpose()?;
        destinations.push((destination(&path, &mut seen)?, target));
    }
    let depfile = depfile
        .map(|path| destination(&lexical_path(&path), &mut seen))
        .transpose()?;
    for path in &seen {
        if path.ancestors().skip(1).any(|parent| seen.contains(parent)) {
            return Err(format!("conflicting output path {}", path.display()).into());
        }
    }
    let parallelism = thread::available_parallelism().map_or(1, usize::from);
    let workers = inputs
        .len()
        .min(parallelism)
        .min(jobs.unwrap_or(parallelism));
    let compile =
        |input: &Path| compile_entry(&sources, input, depfile.is_some()).map_err(|e| e.to_string());
    let results = if workers == 1 {
        inputs
            .iter()
            .map(|input| compile(input))
            .collect::<Vec<_>>()
    } else {
        let cursor = AtomicUsize::new(0);
        thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers {
                handles.push(scope.spawn(|| {
                    let mut results = Vec::new();
                    loop {
                        let index = cursor.fetch_add(1, Ordering::Relaxed);
                        let Some(input) = inputs.get(index) else {
                            break;
                        };
                        results.push((index, compile(input)));
                    }
                    results
                }));
            }
            let mut results: Vec<_> = handles
                .into_iter()
                .flat_map(|h| h.join().expect("build worker panicked"))
                .collect();
            results.sort_unstable_by_key(|(index, _)| *index);
            results.into_iter().map(|(_, result)| result).collect()
        })
    };
    let mut failed = false;
    let mut artifacts = Vec::new();
    let mut rules = String::new();
    for ((input, result), (path, target)) in inputs.iter().zip(results).zip(destinations) {
        let artifact = match result {
            Ok(artifact) => artifact,
            Err(error) => {
                eprintln!("{}: {error}", input.display());
                failed = true;
                continue;
            }
        };
        for message in artifact.messages {
            eprintln!("{message}");
        }
        let Some(bytes) = artifact.bytes else {
            failed = true;
            continue;
        };
        if let Some(target) = target {
            rules.push_str(&target);
            rules.push(':');
            for dependency in artifact.dependencies {
                rules.push(' ');
                rules.push_str(&escape_path(&dependency)?);
            }
            rules.push('\n');
        }
        artifacts.push((path, bytes));
    }
    if failed {
        return Ok(false);
    }
    publish(artifacts, depfile.map(|path| (path, rules.into_bytes())))?;
    Ok(true)
}

fn bundle_name(input: &Path) -> CliResult<OsString> {
    let mut name = if input.is_dir() {
        dunce::canonicalize(input)?
            .file_name()
            .ok_or("missing package directory name")?
            .to_owned()
    } else {
        input.file_stem().ok_or("missing entry name")?.to_owned()
    };
    name.push(".fretb");
    Ok(name)
}

struct Artifact {
    messages: Vec<String>,
    bytes: Option<Vec<u8>>,
    dependencies: BTreeSet<PathBuf>,
}

fn compile_entry(sources: &Sources, input: &Path, record: bool) -> CliResult<Artifact> {
    let (mut files, path) = sources.resolve(input)?;
    if record {
        files.record_build_inputs();
    }
    let uri = (!path.is_dir())
        .then(|| files.project_uri(&path))
        .transpose()?;
    let project = if files.manifest_path().is_none()
        && path.extension().is_some_and(|ext| ext == "fret")
        && let Some(uri) = &uri
    {
        files.compile_standalone(uri, &mut *files.provider()?, Default::default())?
    } else {
        files
            .compile_target(uri.as_slice(), &Default::default())?
            .ok_or("build requires a .fret file or a package with a fret.toml manifest")?
    };
    let catalog = files.catalog();
    let mut diagnostics =
        crate::check::project_diagnostics(&project, files.package_roots(), catalog);
    let has_errors = |items: &[fret_tooling::Diagnostic]| {
        items.iter().any(|item| item.severity == Severity::Error)
    };
    if !has_errors(&diagnostics)
        && let Err(error) = project.blueprint().and_then(|blueprint| {
            blueprint
                .map(|blueprint| blueprint.compile(catalog.tags()))
                .transpose()
        })
    {
        diagnostics.extend(check_error_with_file_uris(
            &error,
            "fret.toml",
            &project.source_uris(),
        ));
    }
    let mut messages: Vec<_> = diagnostics.iter().map(ToString::to_string).collect();
    let bytes = if has_errors(&diagnostics) {
        None
    } else if let Some(uri) = &uri
        && !project.matches_entry(uri)
    {
        messages.push(format!(
            "{uri}: build requires the package entry declared in fret.toml"
        ));
        None
    } else {
        Some(
            project
                .into_fretb()
                .ok_or("this package does not emit a .fretb bundle")?,
        )
    };
    Ok(Artifact {
        messages,
        bytes,
        dependencies: files.into_build_inputs(),
    })
}

fn escape_path(path: &Path) -> CliResult<String> {
    let mut escaped = String::new();
    let path = path.to_str().ok_or("depfile paths must be UTF-8")?;
    let drive = cfg!(windows)
        && matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    for (offset, ch) in path.char_indices() {
        match ch {
            '\n' | '\r' => return Err("depfile paths cannot contain newlines".into()),
            ':' if drive && offset == 1 => escaped.push(':'),
            '$' => escaped.push_str("$$"),
            '\\' if cfg!(windows) => escaped.push('/'),
            ' ' | '\t' | '#' | ':' | '\\' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    Ok(escaped)
}

// Keep relative Make targets relative, even when intermediate directories do not exist.
fn lexical_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if result.file_name().is_some() => {
                result.pop();
            }
            Component::ParentDir if result.has_root() && result.parent().is_none() => {}
            part => result.push(part),
        }
    }
    result
}

// Resolve existing aliases and missing suffixes without creating outputs during preflight.
fn destination(path: &Path, seen: &mut BTreeSet<PathBuf>) -> CliResult<PathBuf> {
    let absolute = lexical_path(&std::path::absolute(path)?);
    let existing = absolute
        .parent()
        .ok_or("expected an output file")?
        .ancestors()
        .find(|parent| parent.is_dir())
        .ok_or("missing output volume")?;
    let base = dunce::canonicalize(existing)?;
    let path = transaction::workspace_path(&base, absolute.strip_prefix(existing)?)?;
    if path.is_dir() {
        return Err(format!("expected an output file at {}", path.display()).into());
    }
    let key = if cfg!(any(windows, target_os = "macos")) {
        PathBuf::from(path.as_os_str().to_ascii_lowercase())
    } else {
        path.clone()
    };
    if !seen.insert(key) {
        return Err(format!("duplicate output path {}", path.display()).into());
    }
    Ok(path)
}

type ArtifactFile = (PathBuf, Vec<u8>);

fn publish(mut bundles: Vec<ArtifactFile>, depfile: Option<ArtifactFile>) -> CliResult<()> {
    let parent = bundles[0]
        .0
        .parent()
        .ok_or("expected an output file")?
        .to_owned();
    // Preflight both batches before writing. Keep unrelated directories on
    // independent locks and install the dependency rules last.
    let external = match depfile {
        Some(file) if file.0.starts_with(&parent) => {
            bundles.push(file);
            None
        }
        Some((path, bytes)) => {
            let dir = path.parent().ok_or("expected a depfile path")?.to_owned();
            Some(prepare(&dir, vec![(path, bytes)])?)
        }
        None => None,
    };
    let outputs = prepare(&parent, bundles)?;
    for (root, writes) in std::iter::once(outputs).chain(external) {
        if !writes.is_empty() {
            transaction::publish_checked(&root, writes, || Ok(()), || Ok(()))?;
        }
    }
    Ok(())
}

fn prepare(
    parent: &Path,
    artifacts: Vec<ArtifactFile>,
) -> CliResult<(PinnedDirectory, Vec<Write>)> {
    fs::create_dir_all(parent)?;
    let root = PinnedDirectory::new(parent)?;
    if root.path() != parent {
        return Err("output directory changed".into());
    }
    transaction::recover(&root)?;
    let mut writes = Vec::new();
    for (path, after) in artifacts {
        let before = match read_source(root.path(), &path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if before.as_deref() != Some(&after) {
            writes.push(Write {
                path,
                before,
                after,
            });
        }
    }
    Ok((root, writes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_windows_drive_colons_are_literal() {
        for (input, expected) in [
            ("A:/a b$#c:d", r"A:/a\ b$$\#c\:d"),
            (r"z:\out\hud.fret", "z:/out/hud.fret"),
        ] {
            let escaped = escape_path(Path::new(input)).unwrap();
            if cfg!(windows) {
                assert_eq!(escaped, expected);
            } else {
                assert!(escaped[1..].starts_with(r"\:"));
            }
        }
        assert_eq!(
            escape_path(Path::new("C:relative")).unwrap(),
            r"C\:relative"
        );
        assert_eq!(escape_path(Path::new("1:/file")).unwrap(), r"1\:/file");
    }
}
