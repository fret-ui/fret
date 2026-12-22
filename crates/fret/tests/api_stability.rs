//! Stable rustdoc accepts any compile failure. Check the very same examples with rustc.
#![cfg(not(target_arch = "wasm32"))]

use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn artifacts() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let exe = env::current_exe().unwrap();
    let profile = exe.ancestors().find(|p| p.join("build").is_dir()).unwrap();
    let mut dirs = vec![profile.join("deps")];
    // Cargo also supports isolated per-unit build directories.
    for package in fs::read_dir(profile.join("build")).unwrap().flatten() {
        if let Ok(units) = fs::read_dir(package.path()) {
            dirs.extend(
                units
                    .flatten()
                    .map(|u| u.path().join("out"))
                    .filter(|p| p.is_dir()),
            );
        }
    }
    let mut libs = Vec::new();
    for dir in &dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            libs.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("libfret-")
                    && p.extension().is_some_and(|e| e == "rlib")
            }));
        }
    }
    libs.sort_by_key(|p| std::cmp::Reverse(p.metadata().unwrap().modified().unwrap()));
    (dirs, libs)
}

fn compile(args: &Path, lib: &Path, body: &str) -> Output {
    let mut child = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args([
            "--edition=2024",
            "--emit=metadata",
            "--error-format=short",
            "-o",
            "-",
            "--extern",
        ])
        .arg(format!("fret={}", lib.display()))
        .arg(format!("@{}", args.display()))
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "fn main() {{ {body} }}").unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn downstream_diagnostics() {
    let mut positive = String::new();
    let mut negative = Vec::new();
    let mut lines = include_str!("../src/semver_doctests.rs").lines();
    while let Some(line) = lines.next() {
        let Some(mode) = line.strip_prefix("/// ```") else {
            continue;
        };
        let body = lines
            .by_ref()
            .take_while(|line| *line != "/// ```")
            .map(|line| line.strip_prefix("/// ").unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        if mode.is_empty() {
            positive.push_str(&format!("{{ {body} }}\n"));
        } else {
            negative.push((mode.strip_prefix("compile_fail,").unwrap(), body));
        }
    }
    assert_eq!(negative.len(), 15);
    assert!(!positive.is_empty());
    let (dirs, libs) = artifacts();
    // A response file keeps Windows command lines below the process limit.
    let args =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("api-{}.args", std::process::id()));
    fs::write(
        &args,
        dirs.iter()
            .map(|dir| format!("-Ldependency={}\n", dir.display()))
            .collect::<String>(),
    )
    .unwrap();
    let mut failures = String::new();
    let lib = libs
        .iter()
        .find(|lib| {
            let output = compile(&args, lib, &positive);
            failures.push_str(&String::from_utf8_lossy(&output.stderr));
            output.status.success() && output.stderr.is_empty()
        })
        .unwrap_or_else(|| panic!("no facade passed positive controls: {failures}"));
    for (code, body) in negative {
        let output = compile(&args, lib, &body);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{body}\n{stderr}");
        let errors: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.split_once(": error"))
            .map(|(_, msg)| msg.split(':').next().unwrap())
            .collect();
        assert_eq!(errors, [format!("[{code}]")], "{body}\n{stderr}");
    }
    fs::remove_file(args).unwrap();
}

// The host tests have no direct compiler dependency. Use the facade's compiler feature.
mod overlay {
    include!("../../fret-host/tests/engine_embedding_contract/fixture/generate.rs");
}
