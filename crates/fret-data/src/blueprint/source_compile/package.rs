use std::{collections::BTreeMap, sync::Arc};

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, compile_package_with_host_tags,
};

use super::super::{Parsed as Result, SourceSnapshot, SourceSpan as Span, UiBlueprint, invalid};
use super::{SourceCompilation, finish_compilation, globals, source_metadata};
use crate::{patch::CustomTagSpec, runtime::FretBundle};

impl UiBlueprint {
    /// Compiles a v1 App and its package dependencies from host-supplied files.
    /// Retains module source spans for the mounted inspector.
    pub fn from_package_files(
        package_root: &str,
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
    ) -> Result<Self> {
        Self::from_package_files_with_image_extents(package_root, files, std::iter::empty())
    }

    /// Compiles a captured App package with its host's custom tag registry.
    pub fn from_package_files_with_tags(
        package_root: &str,
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        tags: &[CustomTagSpec],
    ) -> Result<Self> {
        Self::compile_package_sources(package_root, PackageSources::new(files), tags)
    }

    /// Compiles a captured package with host-resolved atlas sprite extents alongside its files.
    /// Extents use the same package-rooted paths as the file snapshot.
    pub fn from_package_files_with_image_extents(
        package_root: &str,
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        image_extents: impl IntoIterator<Item = (String, (u32, u32))>,
    ) -> Result<Self> {
        Self::compile_package_sources(
            package_root,
            PackageSources::with_image_extents(files, image_extents),
            &[],
        )
    }

    fn compile_package_sources(
        package_root: &str,
        source: PackageSources,
        tags: &[CustomTagSpec],
    ) -> Result<Self> {
        let names = super::host_tag_names(tags);
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let output = compile_package_with_host_tags(
            &source.fs,
            package_root,
            None,
            &CompileOptions::default(),
            &names,
        );
        let compilation = source.compilation(&output, output.fretb.as_deref())?;
        source.into_blueprint(compilation)
    }

    /// Attaches compiler metadata to a verified App image for source inspection.
    /// Supply the compilation output and the input files in source snapshot order.
    /// The entry and facade list is accepted for existing callers. Owner provenance comes from
    /// the compiler output.
    /// The verified image must contain the exact bytes emitted by that compilation.
    pub fn from_package_compilation<'a>(
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
        _root_modules: impl IntoIterator<Item = &'a str>,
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
        let compilation = source.compilation(output, Some(bytes))?;
        globals::verify(&compilation, bundle)?;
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
