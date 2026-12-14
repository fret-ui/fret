use std::{collections::BTreeMap, sync::Arc};

use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, compile_package};

use super::super::{Parsed as Result, SourceSnapshot, SourceSpan as Span, UiBlueprint, invalid};
use super::{SourceCompilation, finish_compilation, globals, source_metadata};
use crate::runtime::FretBundle;

impl UiBlueprint {
    /// Compiles a v1 App and its package dependencies from host-supplied files.
    /// Retains module source spans for the mounted inspector.
    pub fn from_package_files(
        package_root: &str,
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
    ) -> Result<Self> {
        Self::from_package_files_with_image_extents(package_root, files, std::iter::empty())
    }

    /// Compiles a captured package with host-resolved atlas sprite extents alongside its files.
    /// Extents use the same package-rooted paths as the file snapshot.
    pub fn from_package_files_with_image_extents(
        package_root: &str,
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        image_extents: impl IntoIterator<Item = (String, (u32, u32))>,
    ) -> Result<Self> {
        let source = PackageSources::with_image_extents(files, image_extents);
        let output = compile_package(&source.fs, package_root, None, &CompileOptions::default());
        let mut compilation = source.compilation(&output, output.fretb.as_deref())?;
        compilation.global_sources = globals::collect(
            &source.fs,
            package_root,
            &compilation.bytes,
            source.sources.keys().map(String::as_str),
        )?;
        source.into_blueprint(compilation)
    }

    /// Attaches compiler metadata to a verified App image for source inspection.
    /// Supply the output of `compile_package_with_contracts`, the input files in source
    /// snapshot order, and the entry followed by the package's facades in export key order.
    /// The verified image must contain the exact bytes emitted by that compilation.
    pub fn from_package_compilation<'a>(
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        root_modules: impl IntoIterator<Item = &'a str>,
        bundle: &FretBundle,
        output: &'a CompileOutput,
    ) -> Result<Self> {
        let bytes = bundle
            .as_fretb()
            .filter(|bytes| Some(*bytes) == output.fretb.as_deref())
            .ok_or_else(|| {
                invalid(
                    Span::default(),
                    "verified bundle does not match the compiler output",
                )
            })?;
        let source = PackageSources::new(files);
        let mut compilation = source.compilation(output, Some(bytes))?;
        compilation.global_sources =
            globals::collect_linked(&source.fs, root_modules, bundle, &output.source_links)?;
        source.into_blueprint(compilation)
    }
}

struct PackageSources {
    fs: MemoryPackageFs,
    blueprint: UiBlueprint,
    sources: BTreeMap<String, u32>,
}

impl PackageSources {
    fn new(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Self {
        Self::with_image_extents(files, std::iter::empty())
    }

    fn with_image_extents(
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        image_extents: impl IntoIterator<Item = (String, (u32, u32))>,
    ) -> Self {
        let mut fs = MemoryPackageFs::new();
        let mut blueprint = UiBlueprint::default();
        let mut sources = BTreeMap::new();
        for (path, bytes) in files {
            if path.ends_with(".fret")
                && let Ok(source) = std::str::from_utf8(&bytes)
            {
                let file_id = blueprint.source_snapshots.len() as u32;
                let snapshot = Arc::new(SourceSnapshot::for_package_path(&path, source));
                sources.insert(path.clone(), file_id);
                blueprint.source_snapshots.push(snapshot);
            }
            fs.insert_bytes(path, bytes);
        }
        for (path, extent) in image_extents {
            fs.insert_asset_image_extent(path, extent);
        }
        Self {
            fs,
            blueprint,
            sources,
        }
    }

    fn compilation(
        &self,
        output: &CompileOutput,
        bytes: Option<&[u8]>,
    ) -> Result<SourceCompilation> {
        finish_compilation(output, bytes, |path| {
            let file = *self.sources.get(path)?;
            Some((file, self.blueprint.source_snapshots.get(file as usize)?))
        })
    }

    fn into_blueprint(self, mut compilation: SourceCompilation) -> Result<UiBlueprint> {
        let mut blueprint = self.blueprint;
        for (index, snapshot) in blueprint.source_snapshots.iter().enumerate() {
            blueprint.declarations.extend(source_metadata(
                snapshot,
                index as u32,
                Default::default(),
            )?);
        }
        compilation.declarations = blueprint.declarations.as_slice().into();
        blueprint.compilation = Some(Arc::new(compilation));
        Ok(blueprint)
    }
}
