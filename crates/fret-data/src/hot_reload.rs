//! Provider-driven reloads for mounted blueprints.

mod banner;

use crate::{
    BlueprintError, DataStore, Diagnostic, SourceStore, UiBlueprint,
    asset::{
        AssetDirectory, AssetLoaderConfig, AssetProvider, AssetUri, AssetWatches, LoadOutcome,
        LoadProvenance,
    },
    patch::patch_blueprint,
    runtime::MountedBundle,
};
use fret_core::{NodeId, TreeError, UiTree};
use thiserror::Error;

use banner::ErrorBanner;

/// Reload state for an existing mounted blueprint.
///
/// Check [`Self::watches`] for changed files and [`Self::watches_directory`] for membership
/// changes, then call [`Self::reload`] before layout and paint. Providers report these events
/// using the same logical identities used for their reads and listings.
#[derive(Debug)]
pub struct LiveBlueprint {
    root: AssetUri,
    mounted: AssetWatches,
    candidate: AssetWatches,
    load_config: LoadProvenance,
    sources: SourceStore,
    banner: ErrorBanner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Outcome of an attempted update to a live blueprint.
pub enum ReloadOutcome {
    /// A newer revision was applied to the retained mount.
    Applied,
    /// One or more dependencies are still pending.
    Pending,
}

#[derive(Debug, Error)]
/// A live blueprint could not be reloaded.
pub enum ReloadError {
    #[error(transparent)]
    /// Source loading, linking, or validation failed.
    Blueprint(#[from] BlueprintError),
    #[error(transparent)]
    /// Reconciliation could not update the retained tree.
    Tree(#[from] TreeError),
}

impl LiveBlueprint {
    /// Watches a loaded blueprint using its original source options and policy.
    pub fn new(root: AssetUri, blueprint: &UiBlueprint) -> Self {
        let mut mounted = blueprint.asset_watches().clone();
        mounted
            .files
            .extend(blueprint.dependencies.iter().map(|dep| dep.uri.clone()));
        Self {
            root,
            mounted,
            candidate: AssetWatches::default(),
            load_config: blueprint.load_config.as_ref().clone(),
            sources: SourceStore::default(),
            banner: ErrorBanner::default(),
        }
    }

    /// Supplies source options for future reloads. The initial and current mount policies
    /// both continue to constrain source reads and parsing. Selecting document mode permits an
    /// explicit transition from a package to its standalone source.
    pub fn with_load_config(mut self, config: AssetLoaderConfig) -> Self {
        self.load_config.config = config;
        self
    }

    /// Reports whether a revision change at this URI can affect the live blueprint.
    pub fn watches(&self, uri: &AssetUri) -> bool {
        &self.root == uri
            || self.mounted.files().contains(uri)
            || self.candidate.files().contains(uri)
    }

    /// Includes attempted imports and metadata from failed or pending loads for recovery.
    /// With a shared provider, retain the union of all consumers' watched URIs.
    pub fn watched_uris(&self) -> impl Iterator<Item = &AssetUri> {
        std::iter::once(&self.root).chain(
            self.mounted
                .files()
                .union(self.candidate.files())
                .filter(|uri| *uri != &self.root),
        )
    }

    /// Reports whether a change to a directory's direct child names can affect this blueprint.
    pub fn watches_directory(&self, directory: &AssetDirectory) -> bool {
        self.mounted.directories().contains(directory)
            || self.candidate.directories().contains(directory)
    }

    /// Includes membership queries from the mounted revision and the latest attempted load.
    pub fn watched_directories(&self) -> impl Iterator<Item = &AssetDirectory> {
        self.mounted
            .directories()
            .union(self.candidate.directories())
    }

    /// The first source diagnostic currently presented by the banner.
    pub fn banner_diagnostic(&self) -> Option<&Diagnostic> {
        self.banner.diagnostic()
    }

    /// Reloads the existing mount in place. `surface` is the root passed to frame extraction.
    /// Source errors publish a passive banner and leave the mount and its editing state intact.
    /// An applied save clears the banner. Pending assets keep the current banner visible.
    /// An applied reload leaves tracked mount deltas queued for the next surface flush.
    pub fn reload(
        &mut self,
        provider: &mut dyn AssetProvider,
        tree: &mut UiTree,
        surface: NodeId,
        store: &mut DataStore,
        mounted: &mut MountedBundle,
    ) -> Result<ReloadOutcome, ReloadError> {
        self.reload_with(provider, tree, surface, store, mounted, patch_blueprint)
    }

    /// Loads a candidate and invokes the caller's publication entry point.
    /// A failed publication keeps the previous dependency set active and reports its diagnostic.
    pub fn reload_with(
        &mut self,
        provider: &mut dyn AssetProvider,
        tree: &mut UiTree,
        surface: NodeId,
        store: &mut DataStore,
        mounted: &mut MountedBundle,
        publish: impl FnOnce(
            &mut UiTree,
            &mut DataStore,
            &mut MountedBundle,
            UiBlueprint,
        ) -> Result<(), BlueprintError>,
    ) -> Result<ReloadOutcome, ReloadError> {
        if mounted.tree_id() != tree.id() || tree.kind(surface).is_none() {
            return Err(TreeError::MissingNode.into());
        }
        mounted
            .retire_if_root_lost(tree, store)
            .map_err(BlueprintError::from)?;
        let loaded = self.load_config.load(
            provider,
            &self.root,
            &mut self.sources,
            mounted.sandbox_policy(),
            &mut self.candidate,
        );
        let result = loaded.and_then(|outcome| match outcome {
            LoadOutcome::Ready(blueprint) => {
                let load_config = blueprint.load_config.as_ref().clone();
                publish(tree, store, mounted, blueprint)?;
                self.load_config = load_config;
                Ok(ReloadOutcome::Applied)
            }
            LoadOutcome::Pending { .. } => Ok(ReloadOutcome::Pending),
        });
        match result {
            Ok(ReloadOutcome::Applied) => {
                self.mounted = std::mem::take(&mut self.candidate);
                self.clear_banner(tree);
                Ok(ReloadOutcome::Applied)
            }
            Ok(ReloadOutcome::Pending) => Ok(ReloadOutcome::Pending),
            Err(error) => {
                self.banner.publish(tree, surface, &error)?;
                Err(error.into())
            }
        }
    }

    /// Removes the banner when the caller stops live reloading or retires the mount.
    pub fn clear_banner(&mut self, tree: &mut UiTree) {
        self.banner.clear(tree);
    }
}
