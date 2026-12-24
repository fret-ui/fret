use crate::{Error, Generated, Options, generate};
use fret_data::{PackageFs, UiBlueprint, runtime::FretBundle};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

struct Inputs {
    root: PathBuf,
    files: RefCell<BTreeMap<String, Vec<u8>>>,
}
impl Inputs {
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let file = self.root.join(path).canonicalize().ok()?;
        file.starts_with(&self.root).then_some(file)
    }
}
impl PackageFs for Inputs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        let mut names = fs::read_dir(self.resolve(dir)?)
            .ok()?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect::<Vec<_>>();
        names.sort();
        Some(names)
    }
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        if let Some(bytes) = self.files.borrow().get(path) {
            return Some(bytes.clone());
        }
        let bytes = fs::read(self.resolve(path)?).ok()?;
        if path.ends_with(".fret")
            || matches!(path.rsplit('/').next(), Some("fret.toml" | "fret.lock"))
        {
            self.files
                .borrow_mut()
                .insert(path.to_owned(), bytes.clone());
        }
        Some(bytes)
    }
}

/// Compile a filesystem App with the same checked compiler output used for source inspection.
pub fn compile_package(
    manifest_path: impl AsRef<Path>,
    options: &Options,
) -> Result<Generated, Error> {
    compile(manifest_path.as_ref(), options).map(|(generated, _)| generated)
}

/// Compile an App and print Cargo directives for its manifests, lockfiles and linked sources.
pub fn compile_package_for_build(
    manifest_path: impl AsRef<Path>,
    options: &Options,
) -> Result<Generated, Error> {
    let (generated, files) = compile(manifest_path.as_ref(), options)?;
    directives(io::stdout().lock(), &files)?;
    Ok(generated)
}
fn directives(mut out: impl Write, files: &[PathBuf]) -> io::Result<()> {
    for path in files {
        let file = path
            .to_str()
            .filter(|s| !s.contains(['\n', '\r']))
            .ok_or_else(|| io::Error::other("invalid Cargo input path"))?;
        writeln!(out, "cargo:rerun-if-changed={file}")?;
    }
    Ok(())
}
fn compile(manifest: &Path, options: &Options) -> Result<(Generated, Vec<PathBuf>), Error> {
    if manifest.file_name() != Some("fret.toml".as_ref()) {
        return Err(Error::Package("expected fret.toml".into()));
    }
    let root = manifest
        .canonicalize()?
        .parent()
        .ok_or_else(|| Error::Package("missing package root".into()))?
        .to_owned();
    let fs = Inputs {
        root,
        files: RefCell::default(),
    };
    let tags = fret_data::blueprint::host_tag_names(&options.custom_tags);
    let output = fret_data::compile_package_with_host_tags(
        &fs,
        "",
        None,
        &Default::default(),
        &tags.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let bytes = output
        .fretb
        .as_deref()
        .ok_or_else(|| Error::Package(format!("{:?}", output.diagnostics)))?;
    let bundle = FretBundle::from_fretb(bytes, &Default::default())?;
    let files = fs.files.into_inner();
    let watched = files.keys().map(|p| manifest.with_file_name(p)).collect();
    let blueprint = UiBlueprint::from_package_compilation(files, [], &bundle, &output)?;
    let mut generated = generate(&blueprint, options)?;
    generated.dependencies = blueprint
        .source_snapshots
        .iter()
        .filter_map(|s| s.uri().cloned())
        .collect();
    Ok((generated, watched))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watched_files_follow_linked_sources() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("fret.toml");
        fs::write(
            &manifest,
            "[package]\nname='sample'\nversion='0.0.1'\nrole='app'\nentry='src/main.fret'\n",
        )
        .unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/main.fret"),"@fret(1)\nimport { Item } from \"./model.fret\"\nextern item: Item\nexport component App() { row }\n").unwrap();
        fs::write(
            root.path().join("src/model.fret"),
            "@fret(1)\nexport struct Item { count: Int }\n",
        )
        .unwrap();
        fs::write(root.path().join("unused.fret"), "not a module").unwrap();
        let opts = Options::default().with(|o| {
            o.path_types.insert("item".into(), "crate::Item".into());
        });
        let (bindings, files) = compile(&manifest, &opts).unwrap();
        assert!(
            bindings
                .code
                .contains("as ::fret_data::UiCodecLayout>::TYPE_LAYOUT_HASH"),
            "{:?}",
            bindings.manifest.paths
        );
        assert_eq!(files.len(), 3);
        let mut output = Vec::new();
        directives(&mut output, &files).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(
            output
                .lines()
                .filter(|line| line.starts_with("cargo:rerun-if-changed="))
                .count(),
            3
        );
        assert!(output.contains("model.fret") && !output.contains("unused.fret"));
    }
}
