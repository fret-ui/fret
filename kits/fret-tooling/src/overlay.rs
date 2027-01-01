use std::collections::BTreeMap;

use fret_data::asset::{
    AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri, PackageRoots,
};

use crate::Source;

/// An unsaved source layer over a caller-owned asset provider.
pub struct SourceOverlay<'a> {
    provider: &'a mut dyn AssetProvider,
    sources: &'a BTreeMap<String, Source>,
}

impl<'a> SourceOverlay<'a> {
    /// Layers unsaved source revisions over the supplied asset provider.
    pub fn new(provider: &'a mut dyn AssetProvider, sources: &'a BTreeMap<String, Source>) -> Self {
        Self { provider, sources }
    }

    /// Underlying provider used for package roots and unchanged assets.
    pub fn provider(&self) -> &dyn AssetProvider {
        self.provider
    }

    /// Unsaved document revisions keyed by logical URI.
    pub fn sources(&self) -> &'a BTreeMap<String, Source> {
        self.sources
    }
}

impl std::fmt::Debug for SourceOverlay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceOverlay")
            .field("uris", &self.sources.keys())
            .finish_non_exhaustive()
    }
}

impl AssetProvider for SourceOverlay<'_> {
    fn package_roots(&self) -> &PackageRoots {
        self.provider.package_roots()
    }

    fn supports_scheme(&self, scheme: &str) -> bool {
        self.provider.supports_scheme(scheme)
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.provider.discover(directory).with_entries(
            self.sources
                .keys()
                .filter_map(|uri| self.package_roots().resolve(uri).ok())
                .filter_map(|uri| directory.child_containing(&uri).map(str::to_owned)),
        )
    }

    fn companion_palette_candidates(&self, package: &str) -> Vec<AssetUri> {
        let mut candidates = self.provider.companion_palette_candidates(package);
        candidates.extend(
            self.sources
                .keys()
                .filter_map(|uri| self.package_roots().resolve(uri).ok())
                .filter(|uri| uri.companion_palette_directory_scope() == Some(package)),
        );
        candidates
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        if let Some(source) = self.sources.get(uri) {
            AssetStatus::Ready {
                bytes: AssetBytes::Shared(source.text().as_bytes().into()),
                rev: revision(source),
            }
        } else {
            self.provider.fetch(uri)
        }
    }

    fn release(&mut self, uri: &AssetUri) {
        if !self.sources.contains_key(uri.as_str()) {
            self.provider.release(uri);
        }
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.sources.get(uri).map_or_else(
            || self.provider.revision(uri),
            |source| Some(revision(source)),
        )
    }
}

fn revision(source: &Source) -> u64 {
    u64::from_str_radix(&source.version()[..16], 16).expect("a Source version is lowercase SHA-256")
}
