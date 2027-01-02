#![forbid(unsafe_code)]

mod add;
mod ai;
mod api_check;
mod audit_layout;
mod author;
mod build;
mod check;
mod color;
mod files;
mod icons;
mod init;
mod l10n;
mod lint;
mod mcp;
mod patch;
mod preview;
mod semver_check;
mod skill;
mod skin;
mod theme;
mod tokens;
mod transaction;
mod upgrade;

use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use fret_bindgen::{
    Generated, Options, RustEdition, TargetLanguage, generate, generate_with_provider,
};
use fret_cli::dtcg;
use fret_data::{
    asset::{AssetProvider, AssetUri},
    schema::EngineSchemaManifest,
};
use fret_tooling::{catalog::ProjectCatalog, project::ProjectCompilation};

use files::Sources;

type CliResult<T> = Result<T, Box<dyn Error>>;

const BINDGEN_USAGE: &str = "<source.fret> [-o|--output|--out <bindings.rs>] [--check] [--root <dir>] \
[--package @org/pkg=<dir>]... [--builtin] [--catalog <path>] [--entry <component>] [--module <identifier>] \
[--target rust|c99|cpp20|csharp] [--engine-schema <path>] [--edition 2015|2018|2021|2024] \
[--path-type <path=RustType>] [--path-name <path=identifier>] [--action-name <action=identifier>]";
const CHECK_USAGE: &str = "Usage: fret check <source.fret|dir> [-A|--allow <rule|group>] [-W|--warn <rule|group>] \
[-D|--deny <rule|group>] [-F|--forbid <rule|group>] [--root <dir>] \
[--package @org/pkg=<dir>]... [--builtin] [--catalog <path>] [--entry <component>] [--format human|compact|json|sarif] [--fix] [--deny-warnings] [--schema-json [out.json]] \
[--sandbox [--max-nodes <N>] [--max-backdrop-blurs <M>]]
       fret check --list-lints | --explain <rule> [--format human|json]
       fret lint (alias for fret check)";
const TOKENS_USAGE: &str =
    "Usage: fret tokens dtcg-to-fret <input> [-o|--output|--out <output>] [--theme <name>]
       fret tokens fret-to-dtcg <input> [-o|--output|--out <output>] [--theme <name> | --all-modes] \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]
       fret tokens check <entry.fret> [--wcag <aa|aaa>] [--apca] [--apca-threshold <Lc>] [--json] \
[--root <dir>] [--package @org/pkg=<dir>]... [--builtin]
       fret tokens import --from shadcn <theme.json> [-o <theme.fret>]
       fret tokens derive --accent <color> --neutral <color> [-o <theme.fret>]";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).flat_map(split_long_flag);
    let result = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("bindgen") => source_command(args, false),
        Some("check" | "lint") => source_command(args, true),
        Some("build") => build::run(args),
        Some("semver-check") => semver_check::run(args),
        Some("api-check") => api_check::run(args),
        Some("fmt") => author::fmt_run(args),
        Some("docs") => author::docs_run(args),
        Some("add") => add::run(args),
        Some("init") => init::run(args),
        Some("icons") => icons::run(args),
        Some("diff") => upgrade::diff_run(args),
        Some("upgrade") => upgrade::run(args),
        Some("context-pack") => ai::context_run(args),
        Some("apply-and-verify") => ai::verify_run(args),
        Some("fixes") => ai::fixes_run(args),
        Some("stress") => ai::stress_run(args),
        Some("mcp") => mcp::run(args),
        Some("patch") => patch::run(args),
        Some("preview") => preview::run(args),
        Some("audit-layout") => audit_layout::run(args),
        Some("skill") => skill::run(args),
        Some("skin") => skin::run(args),
        Some("theme") => theme::run(args),
        Some("tokens") => tokens_command(args),
        Some("l10n") => l10n::run(args),
        Some("-h" | "--help") => {
            print_help();
            Ok(true)
        }
        Some("-V" | "--version") => {
            println!("fret {}", env!("CARGO_PKG_VERSION"));
            Ok(true)
        }
        None => {
            print_help();
            Ok(false)
        }
        Some(command) => Err(format!("unknown command {command:?}").into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("fret: {error}");
            ExitCode::FAILURE
        }
    }
}

fn split_long_flag(arg: OsString) -> impl Iterator<Item = OsString> {
    if let Some(value) = arg.to_str().filter(|value| value.starts_with("--"))
        && let Some((flag, next)) = value.split_once('=')
    {
        return [Some(OsString::from(flag)), Some(OsString::from(next))]
            .into_iter()
            .flatten();
    }
    [Some(arg), None].into_iter().flatten()
}

fn print_help() {
    println!(
        "Usage: fret <command> ...\n       fret --version | -V\n\nUsage: fret bindgen {BINDGEN_USAGE}"
    );
    for usage in [
        CHECK_USAGE,
        build::USAGE,
        semver_check::USAGE,
        api_check::USAGE,
        author::FMT_USAGE,
        author::DOCS_USAGE,
        preview::USAGE,
        audit_layout::USAGE,
        skill::USAGE,
        skin::USAGE,
        theme::USAGE,
        patch::USAGE,
        add::USAGE,
        init::USAGE,
        icons::USAGE,
        upgrade::DIFF_USAGE,
        upgrade::USAGE,
        ai::CONTEXT_USAGE,
        ai::VERIFY_USAGE,
        ai::FIXES_USAGE,
        ai::STRESS_USAGE,
        mcp::USAGE,
        TOKENS_USAGE,
        l10n::USAGE,
    ] {
        println!("{usage}");
    }
}

fn source_command(args: impl Iterator<Item = OsString>, check: bool) -> CliResult<bool> {
    let usage = if check {
        CHECK_USAGE.to_owned()
    } else {
        format!("Usage: fret bindgen {BINDGEN_USAGE}")
    };
    let mut args = args.peekable();
    let mut input = None;
    let mut output = None;
    let mut sources = Sources::default();
    let mut options = Options::default();
    let mut discovery = None;
    let mut check_options = check::Options::default();
    let mut edition = None;
    let mut target = None;
    let mut engine_schema = None;
    let mut verify_bindings = false;
    while let Some(arg) = args.next() {
        let flag = arg.to_str();
        match flag {
            Some("-h" | "--help") => {
                println!("{usage}");
                return Ok(true);
            }
            Some("-o" | "--output" | "--out") => set_once(
                &mut output,
                next_output_path(&mut args, &arg, |value| is_known_source_flag(value, check))?,
                "--output",
            )?,
            Some("--root" | "--package" | "--builtin" | "--catalog") => {
                source_option(&mut sources, &arg, &mut args)?;
            }
            Some("--entry") => {
                set_once(&mut options.entry, utf8(next(&mut args, &arg)?)?, "--entry")?
            }
            Some("--check") if !check => verify_bindings = true,
            Some("--module") if !check => set_once(
                &mut options.module,
                utf8(next(&mut args, &arg)?)?,
                "--module",
            )?,
            Some("--target") if !check => {
                let value = utf8(next(&mut args, &arg)?)?;
                let selected = match value.as_str() {
                    "rust" => TargetLanguage::Rust,
                    "c99" => TargetLanguage::C99,
                    "cpp20" => TargetLanguage::Cpp20,
                    "csharp" => TargetLanguage::CSharp,
                    _ => return Err(format!("unsupported bindgen target {value:?}").into()),
                };
                set_once(&mut target, selected, "--target")?;
                options.target = selected;
            }
            Some("--engine-schema") if !check => set_once(
                &mut engine_schema,
                PathBuf::from(next(&mut args, &arg)?),
                "--engine-schema",
            )?,
            Some("--edition") if !check => {
                let value = utf8(next(&mut args, &arg)?)?;
                let selected = match value.as_str() {
                    "2015" => RustEdition::E2015,
                    "2018" => RustEdition::E2018,
                    "2021" => RustEdition::E2021,
                    "2024" => RustEdition::E2024,
                    _ => return Err(format!("unsupported Rust edition {value:?}").into()),
                };
                set_once(&mut edition, selected, "--edition")?;
                options.edition = selected;
            }
            Some("--path-type" | "--path-name" | "--action-name") if !check => {
                let overrides = match flag {
                    Some("--path-type") => &mut options.path_types,
                    Some("--path-name") => &mut options.path_names,
                    _ => &mut options.action_names,
                };
                let pair = utf8(next(&mut args, &arg)?)?;
                let (name, value) = pair
                    .split_once('=')
                    .ok_or("expected a name=value override")?;
                if overrides
                    .insert(name.to_owned(), value.to_owned())
                    .is_some()
                {
                    return Err(format!("duplicate override for {name:?}").into());
                }
            }
            Some("--list-lints") if check => {
                set_once(&mut discovery, lint::Discovery::List, "lint discovery mode")?
            }
            Some("--explain") if check => set_once(
                &mut discovery,
                lint::Discovery::Explain(utf8(next(&mut args, &arg)?)?),
                "lint discovery mode",
            )?,
            Some("--deny-warnings") if check => check_options.deny_warnings = true,
            Some(flag) if check && lint::parse_flag(flag).is_some() => {
                let (level, attached) = lint::parse_flag(flag).ok_or("invalid lint level")?;
                let rule = match attached {
                    Some(name) => name.to_owned(),
                    None => utf8(next(&mut args, &arg)?)?,
                };
                if rule.is_empty() || rule.starts_with('-') {
                    return Err(format!("expected a lint name after {flag}").into());
                }
                check_options.lints.push((rule.replace('-', "_"), level));
            }
            Some("--fix") if check => check_options.fix = true,
            Some("--sandbox") if check => check_options.sandbox = true,
            Some("--max-nodes") if check => set_once(
                &mut check_options.max_nodes,
                utf8(next(&mut args, &arg)?)?.parse()?,
                "--max-nodes",
            )?,
            Some("--max-backdrop-blurs") if check => set_once(
                &mut check_options.max_backdrop_blurs,
                utf8(next(&mut args, &arg)?)?.parse()?,
                "--max-backdrop-blurs",
            )?,
            Some("--format") if check => {
                check_options.format = check::Format::parse(&utf8(next(&mut args, &arg)?)?)?
            }
            Some("--schema-json") if check => {
                let file = if args.peek().is_some_and(|arg| {
                    !arg.to_str().is_some_and(|arg| arg.starts_with('-'))
                        && (input.is_some()
                            || Path::new(arg).extension().is_some_and(|ext| ext == "json"))
                }) {
                    args.next().map(PathBuf::from)
                } else {
                    None
                };
                set_once(&mut check_options.schema_output, file, "--schema-json")?;
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}").into());
            }
            _ => set_once(&mut input, PathBuf::from(arg), "input")?,
        }
    }
    if let Some(query) = discovery {
        return lint::discover(query, check_options.format);
    }
    let input = input.ok_or(usage)?;
    if check {
        if !check_options.sandbox
            && (check_options.max_nodes.is_some() || check_options.max_backdrop_blurs.is_some())
        {
            return Err("--max-nodes and --max-backdrop-blurs require --sandbox".into());
        }
        if let Some(output) = output {
            if matches!(check_options.schema_output, Some(Some(_))) {
                return Err("duplicate schema output".into());
            }
            check_options.schema_output = Some(Some(output));
        }
        check::run(&input, &sources, options.entry.as_deref(), check_options)
    } else {
        if verify_bindings && output.is_none() {
            return Err("fret bindgen --check requires -o/--output/--out <bindings.rs>".into());
        }
        if let Some(schema_path) = engine_schema {
            let schema_json = fs::read_to_string(&schema_path)
                .map_err(|error| format!("{}: {error}", schema_path.display()))?;
            let manifest = EngineSchemaManifest::from_json(&schema_json)
                .map_err(|error| format!("{}: {error}", schema_path.display()))?;
            options.engine_schema = Some(manifest);
        }
        let (files, input) = sources.resolve(&input)?;
        let uri = files.project_uri(&input)?;
        options.custom_tags = files.catalog().tags().to_vec();
        let generated = if let Some(project) = files.compile_entry(&uri)? {
            let provider = files.provider()?;
            generate_project_bindings(&*provider, &project, &uri, files.catalog(), &options)?
        } else {
            let mut provider = files.into_provider()?;
            generate_with_provider(&mut *provider, &uri, &options)?
                .ok_or("waiting for an imported asset")?
        };
        if let Some(path) = output {
            if verify_bindings {
                generated.assert_bindings_in_sync(&path)?;
            } else {
                generated.write_if_changed(path)?;
            }
        } else {
            io::stdout().lock().write_all(generated.code().as_bytes())?;
        }
        Ok(true)
    }
}

fn generate_project_bindings(
    provider: &dyn AssetProvider,
    project: &ProjectCompilation,
    uri: &AssetUri,
    catalog: &ProjectCatalog,
    options: &Options,
) -> CliResult<Generated> {
    if project.package_role() == Some(fret_tooling::project::PackageRole::Library) {
        return Err(fret_bindgen::Error::MissingAppBundle.into());
    }
    let (blueprint, diagnostics) = preview::project_blueprint(provider, project, uri, catalog);
    let blueprint = blueprint.ok_or_else(|| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(generate(&blueprint, options)?)
}

fn tokens_command(mut args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    let command = args.next().ok_or(TOKENS_USAGE)?;
    let exporting = match command.to_str() {
        Some("check") => return tokens::run(args),
        Some("import") => return tokens::import_run(args),
        Some("derive") => return tokens::derive_run(args),
        Some("dtcg-to-fret") => false,
        Some("fret-to-dtcg") => true,
        Some("-h" | "--help") => {
            println!("{TOKENS_USAGE}");
            return Ok(true);
        }
        _ => return Err(format!("unknown tokens command {command:?}\n{TOKENS_USAGE}").into()),
    };
    let mut input = None;
    let mut output = None;
    let mut theme = None;
    let mut all_modes = false;
    let mut sources = Sources::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{TOKENS_USAGE}");
                return Ok(true);
            }
            Some("-o" | "--output" | "--out") => set_once(
                &mut output,
                next_output_path(&mut args, &arg, |value| {
                    matches!(
                        value,
                        "-h" | "--help"
                            | "-o"
                            | "--output"
                            | "--out"
                            | "--theme"
                            | "--all-modes"
                            | "--root"
                            | "--package"
                            | "--builtin"
                            | "--catalog"
                    )
                })?,
                "--output",
            )?,
            Some("--theme") => set_once(&mut theme, utf8(next(&mut args, &arg)?)?, "--theme")?,
            Some("--all-modes") if exporting => all_modes = true,
            Some("--root" | "--package" | "--builtin" | "--catalog") if exporting => {
                source_option(&mut sources, &arg, &mut args)?;
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(format!("unknown option {flag:?}").into());
            }
            _ => set_once(&mut input, PathBuf::from(arg), "input")?,
        }
    }
    if all_modes && theme.is_some() {
        return Err("--all-modes and --theme are mutually exclusive".into());
    }
    let path = input.ok_or(TOKENS_USAGE)?;
    let generation = if exporting {
        let (files, input) = sources.resolve(&path)?;
        let uri = files.project_uri(&input)?;
        let mut provider = files.provider()?;
        dtcg::source::load_entry_with_manifest(&mut *provider, &uri, |id, source| {
            files.package_manifest(id, source)
        })
        .and_then(|(entry, modules)| {
            dtcg::export_modules(&entry, &modules, theme.as_deref(), all_modes)
        })
    } else {
        dtcg::migrate_dtcg_to_fret(&fs::read_to_string(&path)?, theme.as_deref())
    }
    .map_err(|error| format!("{}: {error}", path.display()))?;
    write_output(output.as_deref(), &generation)?;
    Ok(true)
}

fn source_option(
    sources: &mut Sources,
    arg: &OsString,
    args: &mut impl Iterator<Item = OsString>,
) -> CliResult<()> {
    match arg.to_str() {
        Some("--root") => set_once(&mut sources.root, PathBuf::from(next(args, arg)?), "--root")?,
        Some("--package") => {
            let pair = utf8(next(args, arg)?)?;
            let (name, dir) = pair
                .split_once('=')
                .filter(|(_, dir)| !dir.is_empty())
                .ok_or("expected --package @org/pkg=<dir>")?;
            fret_data::asset::PackageRoots::new().insert(name)?;
            if sources
                .packages
                .insert(name.to_owned(), PathBuf::from(dir))
                .is_some()
            {
                return Err(format!("duplicate package {name:?}").into());
            }
        }
        Some("--builtin") => sources.builtin = true,
        Some("--catalog") => set_once(
            &mut sources.catalog,
            PathBuf::from(next(args, arg)?),
            "--catalog",
        )?,
        _ => unreachable!("source options are dispatched by the caller"),
    }
    Ok(())
}

fn write_output(path: Option<&Path>, content: &str) -> CliResult<()> {
    match path {
        Some(path) => fs::write(path, content)?,
        None => io::stdout().lock().write_all(content.as_bytes())?,
    }
    Ok(())
}

fn next(args: &mut impl Iterator<Item = OsString>, flag: &OsString) -> CliResult<OsString> {
    args.next()
        .ok_or_else(|| format!("expected a value after {flag:?}").into())
}

fn next_output_path(
    args: &mut impl Iterator<Item = OsString>,
    flag: &OsString,
    is_known_flag: impl FnOnce(&str) -> bool,
) -> CliResult<PathBuf> {
    let value = next(args, flag)?;
    if let Some(option) = value.to_str().filter(|option| is_known_flag(option)) {
        return Err(
            format!("expected an output path after {flag:?}, found option {option:?}").into(),
        );
    }
    Ok(PathBuf::from(value))
}

fn is_known_source_flag(value: &str, check: bool) -> bool {
    matches!(
        value,
        "-h" | "--help"
            | "-o"
            | "--output"
            | "--out"
            | "--root"
            | "--package"
            | "--builtin"
            | "--catalog"
            | "--entry"
    ) || if check {
        lint::parse_flag(value).is_some()
            || matches!(
                value,
                "--list-lints"
                    | "--explain"
                    | "--deny-warnings"
                    | "--fix"
                    | "--sandbox"
                    | "--max-nodes"
                    | "--max-backdrop-blurs"
                    | "--format"
                    | "--schema-json"
            )
    } else {
        matches!(
            value,
            "--check"
                | "--module"
                | "--target"
                | "--engine-schema"
                | "--edition"
                | "--path-type"
                | "--path-name"
                | "--action-name"
        )
    }
}

fn set_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> CliResult<()> {
    if slot.is_some() {
        return Err(format!("duplicate {flag}").into());
    }
    *slot = Some(value);
    Ok(())
}

fn utf8(value: OsString) -> CliResult<String> {
    value
        .into_string()
        .map_err(|_| "expected a UTF-8 argument".into())
}

#[cfg(test)]
#[path = "gallery_tests.rs"]
mod gallery_tests;
