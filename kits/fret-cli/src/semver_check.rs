use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use fret_tooling::{
    Diagnostic, Severity,
    catalog::ProjectCatalogError,
    project::{
        AbiSnapshot, LibraryApiSnapshot, MANIFEST_FILENAME, PackageRole, ProjectCompilation,
    },
};

use crate::{
    CliResult,
    check::{Format, write_diagnostics},
    files::Sources,
    next, set_once, source_option, transaction, utf8, write_output,
};

pub(super) const USAGE: &str = "Usage: fret semver-check <new> --baseline <old> [--format compact|json]
       fret semver-check <old> <new> [--format compact|json]
       fret semver-check <app> (--write-baseline <path> | --emit-snapshot)

App inputs accept package directories, fret.toml, or entry .fret files. A baseline also accepts snapshot JSON.
Relative input and snapshot paths are resolved from --root when supplied.
Package sources accept --root <dir>, --package @org/pkg=<dir>, --builtin, and --catalog <path>.";

#[derive(Clone, Copy)]
pub(super) enum Contract {
    App,
    Library,
}

impl Contract {
    fn usage(self) -> &'static str {
        match self {
            Self::App => USAGE,
            Self::Library => crate::api_check::USAGE,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Library => "library",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::App => "semver-check",
            Self::Library => "api-check",
        }
    }

    fn snapshot_label(self) -> &'static str {
        match self {
            Self::App => "ABI snapshot",
            Self::Library => "library API snapshot",
        }
    }

    fn snapshot(self, project: ProjectCompilation) -> Option<Snapshot> {
        match self {
            Self::App => project.into_abi().map(Snapshot::App),
            Self::Library => project.into_library_api().map(Snapshot::Library),
        }
    }

    fn read(self, bytes: &[u8]) -> Result<Snapshot, String> {
        match self {
            Self::App => serde_json::from_slice(bytes)
                .map(Snapshot::App)
                .map_err(|error| error.to_string()),
            Self::Library => LibraryApiSnapshot::from_json(
                std::str::from_utf8(bytes).map_err(|error| error.to_string())?,
            )
            .map(Snapshot::Library),
        }
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Snapshot {
    App(AbiSnapshot),
    Library(LibraryApiSnapshot),
}

struct Options {
    baseline: Option<PathBuf>,
    candidate: PathBuf,
    output: Option<PathBuf>,
    emit: bool,
    format: Format,
    sources: Sources,
}

fn parse_args(
    contract: Contract,
    mut args: impl Iterator<Item = OsString>,
) -> CliResult<Option<Options>> {
    let mut inputs = Vec::new();
    let mut baseline = None;
    let mut output = None;
    let mut emit = None;
    let mut format = None;
    let mut sources = Sources::default();
    while let Some(arg) = args.next() {
        let mut values = args.by_ref().take_while(|value| {
            !value.is_empty() && !value.as_encoded_bytes().starts_with(b"--") && value != "-h"
        });
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--baseline") => set_once(
                &mut baseline,
                PathBuf::from(next(&mut values, &arg)?),
                "--baseline",
            )?,
            Some("--write-baseline") => set_once(
                &mut output,
                PathBuf::from(next(&mut values, &arg)?),
                "--write-baseline",
            )?,
            Some("--emit-snapshot") => set_once(&mut emit, (), "--emit-snapshot")?,
            Some("--format") => {
                let value = utf8(next(&mut values, &arg)?)?;
                let selected = Format::parse(&value)?;
                set_once(&mut format, selected, "--format")?;
            }
            Some("--builtin") if sources.builtin => return Err("duplicate --builtin".into()),
            Some("--root" | "--package" | "--builtin" | "--catalog") => {
                source_option(&mut sources, &arg, &mut values)?
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}").into());
            }
            _ => inputs.push(PathBuf::from(arg)),
        }
    }
    let (baseline, candidate) = match (inputs.as_slice(), baseline.as_deref()) {
        ([old, new], None) => (Some(old.as_path()), new),
        ([new], old) if old.is_some() || emit.is_some() || output.is_some() => (old, new),
        _ => return Err(format!("invalid input combination\n{}", contract.usage()).into()),
    };
    let root = sources.project_root();
    Ok(Some(Options {
        baseline: baseline.map(|path| root.join(path)),
        candidate: root.join(candidate),
        output: output.map(|path| root.join(path)),
        emit: emit.is_some(),
        format: format.unwrap_or(Format::Compact),
        sources,
    }))
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    run_contract(Contract::App, args)
}

pub(super) fn run_contract(
    contract: Contract,
    args: impl Iterator<Item = OsString>,
) -> CliResult<bool> {
    let args: Vec<_> = args.collect();
    let requests = |format: &str| {
        args.windows(2)
            .any(|pair| pair[0] == "--format" && pair[1] == format)
    };
    let error_format = if requests("sarif") {
        Format::Sarif
    } else if requests("json") {
        Format::Json
    } else if requests("human") {
        Format::Human
    } else {
        Format::Compact
    };
    let Options {
        baseline,
        candidate,
        output,
        emit,
        format,
        sources,
    } = match parse_args(contract, args.into_iter()) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{}", contract.usage());
            return Ok(true);
        }
        Err(error) => {
            let diagnostic = operation_error(
                Path::new("<arguments>"),
                "cli.invalid-arguments",
                error.to_string(),
            );
            write_diagnostics(error_format, &[diagnostic], false)?;
            return Ok(false);
        }
    };
    let mut diagnostics = Vec::new();
    let old = baseline
        .as_deref()
        .and_then(|path| read_baseline(contract, &sources, path, &mut diagnostics));
    let candidate = compile_project(contract, &sources, &candidate, &mut diagnostics);
    if let (Some(old), Some(project)) = (&old, &candidate) {
        diagnostics.extend(
            match old {
                Snapshot::App(old) => project.diff_abi(old),
                Snapshot::Library(old) => project.diff_library_api(old),
            }
            .into_iter()
            .flatten(),
        );
    }
    let mut payload = None;
    if !has_errors(&diagnostics)
        && (emit || output.is_some())
        && let Some(snapshot) = candidate.and_then(|project| contract.snapshot(project))
    {
        match write_snapshot(&snapshot, output.as_deref()) {
            Ok(json) if emit => payload = Some(json),
            Ok(_) => {}
            Err(error) => diagnostics.push(operation_error(
                output.as_deref().unwrap_or_else(|| Path::new("<stdout>")),
                "E608",
                format!("could not write {}: {error}", contract.snapshot_label()),
            )),
        }
    }
    write_diagnostics(format, &diagnostics, payload.is_some())?;
    if let Some(json) = payload {
        write_output(None, &json)?;
    }
    Ok(!has_errors(&diagnostics))
}

fn write_snapshot(snapshot: &Snapshot, output: Option<&Path>) -> CliResult<String> {
    let mut json = serde_json::to_string_pretty(snapshot)?;
    json.push('\n');
    if let Some(path) = output {
        transaction::replace(path, json.as_bytes().to_vec())?;
    }
    Ok(json)
}

fn read_baseline(
    contract: Contract,
    sources: &Sources,
    path: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Snapshot> {
    if !path.is_dir()
        && (path.extension().is_some_and(|ext| ext == "json")
            || (path.is_file() && !is_package_file(path)))
    {
        let label = contract.snapshot_label();
        let snapshot = fs::read(path)
            .map_err(|error| format!("could not read {label}: {error}"))
            .and_then(|bytes| {
                contract
                    .read(&bytes)
                    .map_err(|error| format!("invalid {label}: {error}"))
            });
        match snapshot {
            Ok(snapshot) => Some(snapshot),
            Err(message) => {
                diagnostics.push(operation_error(path, "E608", message));
                None
            }
        }
    } else {
        compile_project(contract, sources, path, diagnostics)
            .and_then(|project| contract.snapshot(project))
    }
}

fn compile_project(
    contract: Contract,
    sources: &Sources,
    input: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ProjectCompilation> {
    match load_project(contract, sources, input) {
        Ok(mut project) => {
            let succeeded = !has_errors(&project.diagnostics);
            diagnostics.append(&mut project.diagnostics);
            succeeded.then_some(project)
        }
        Err(error) => {
            diagnostics.push(match error.downcast::<ProjectCatalogError>() {
                Ok(error) => error.diagnostic(&error.path().to_string_lossy()),
                Err(error) => operation_error(input, "E601", error.to_string()),
            });
            None
        }
    }
}

fn load_project(
    contract: Contract,
    sources: &Sources,
    input: &Path,
) -> CliResult<ProjectCompilation> {
    let label = contract.label();
    let path = std::path::absolute(input)?;
    let metadata =
        fs::metadata(&path).map_err(|error| format!("could not read {label} input: {error}"))?;
    let explicit_manifest = if metadata.is_dir() {
        let manifest = path.join(MANIFEST_FILENAME);
        if !manifest.is_file() {
            return Err(format!("{label} directory must contain its own fret.toml").into());
        }
        Some(manifest)
    } else if metadata.is_file()
        && path
            .file_name()
            .is_some_and(|name| name == MANIFEST_FILENAME)
    {
        Some(path.clone())
    } else if metadata.is_file() && path.extension().is_some_and(|ext| ext == "fret") {
        None
    } else {
        return Err(format!(
            "{} requires a package directory, fret.toml, or a public .fret file",
            contract.command()
        )
        .into());
    };
    let (files, _) = sources.resolve(&path)?;
    let manifest = files
        .manifest_path()
        .ok_or_else(|| format!("no fret.toml found for {label} input"))?;
    if let Some(explicit) = explicit_manifest
        && dunce::canonicalize(manifest)? != dunce::canonicalize(explicit)?
    {
        return Err(
            format!("the resolved fret.toml does not match the explicit {label} input").into(),
        );
    }
    let project = files
        .compile_target(&[], &Default::default())?
        .ok_or_else(|| format!("could not compile the specified {label} package"))?;
    match (contract, project.package_role()) {
        (Contract::App, Some(PackageRole::Library)) => {
            return Err("use `fret api-check` to compare a role = \"library\" source API".into());
        }
        (Contract::Library, Some(PackageRole::App)) => {
            return Err("use `fret semver-check` to compare a role = \"app\" ABI".into());
        }
        _ => {}
    }
    if !has_errors(&project.diagnostics) {
        let uri = if metadata.is_file() && path.extension().is_some_and(|ext| ext == "fret") {
            Some(files.project_uri(&path)?)
        } else {
            None
        };
        match contract {
            Contract::App
                if project.abi().is_none()
                    || uri.as_ref().is_some_and(|uri| !project.matches_entry(uri)) =>
            {
                return Err("semver-check requires an App package or its declared entry".into());
            }
            Contract::Library
                if project.library_api().is_none()
                    || uri.as_ref().is_some_and(|uri| !project.matches_facade(uri)) =>
            {
                return Err(
                    "api-check requires a role = \"library\" package or a declared public facade"
                        .into(),
                );
            }
            _ => {}
        }
    }
    Ok(project)
}

fn operation_error(path: &Path, code: &'static str, message: String) -> Diagnostic {
    let mut diagnostic = Diagnostic::unresolved(&path.to_string_lossy(), message);
    diagnostic.code = code;
    diagnostic
}

fn is_package_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "fret")
        || path
            .file_name()
            .is_some_and(|name| name == MANIFEST_FILENAME)
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|item| item.severity == Severity::Error)
}
