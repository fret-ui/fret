use std::{collections::BTreeSet, fmt};

use smol_str::{SmolStr, format_smolstr};

use super::{AssetUri, InvalidAssetUri, PackageRoots};

/// A canonical directory in an asset provider's logical namespace.
///
/// The workspace root is `""`. A package or scheme scope has its own root, such as
/// `@org/pkg` or `asset://scene`. Parent traversal stops at that root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetDirectory {
    path: SmolStr,
    scope_len: usize,
}

impl AssetDirectory {
    /// Resolves a directory name using the provider's package boundaries.
    pub fn new(roots: &PackageRoots, path: &str) -> Result<Self, InvalidAssetUri> {
        let prefix = if path.is_empty() {
            SmolStr::default()
        } else {
            format_smolstr!("{path}/")
        };
        let probe = roots.resolve(&format_smolstr!("{prefix}fret.toml"))?;
        Self::of(&probe).ok_or(InvalidAssetUri)
    }

    /// Returns the containing directory of an asset. A scheme URI consisting of just
    /// the scope segment has no containing directory in that scope.
    pub fn of(uri: &AssetUri) -> Option<Self> {
        let scope_len = if let Some(path) = uri.scheme_path() {
            let (scope, _) = path.split_once('/')?;
            uri.as_str().len() - path.len() + scope.len()
        } else {
            uri.package_id().map_or(0, str::len)
        };
        let path = uri.as_str().rsplit_once('/').map_or("", |(dir, _)| dir);
        Some(Self {
            path: path.into(),
            scope_len,
        })
    }

    /// Returns the canonical directory name without a trailing separator.
    pub fn as_str(&self) -> &str {
        &self.path
    }

    /// Returns the package ID for a package-qualified directory.
    pub fn package_id(&self) -> Option<&str> {
        self.path.starts_with('@').then(|| self.scope())
    }

    /// Returns the URI scheme for a scheme-qualified directory.
    pub fn scheme(&self) -> Option<&str> {
        self.scope().split_once("://").map(|(scheme, _)| scheme)
    }

    /// Returns the directory path relative to its logical scope.
    pub fn rel_path(&self) -> &str {
        self.path[self.scope_len..].trim_start_matches('/')
    }

    /// Returns the parent directory if it is still inside the same logical scope.
    pub fn parent(&self) -> Option<Self> {
        if self.path.len() == self.scope_len {
            return None;
        }
        Some(Self {
            path: self.path.rsplit_once('/').map_or("", |(dir, _)| dir).into(),
            scope_len: self.scope_len,
        })
    }

    /// Returns the name of the direct child containing `uri` in this directory.
    pub fn child_containing<'a>(&self, uri: &'a AssetUri) -> Option<&'a str> {
        if self.package_id() != uri.package_id() || self.scheme() != uri.scheme() {
            return None;
        }
        self.suffix(uri.as_str())?.split('/').next()
    }

    pub(super) fn scope(&self) -> &str {
        &self.path[..self.scope_len]
    }

    #[cfg(feature = "source")]
    pub(super) fn root(&self) -> Self {
        Self {
            path: self.scope().into(),
            scope_len: self.scope_len,
        }
    }

    pub(super) fn suffix<'a>(&self, path: &'a str) -> Option<&'a str> {
        if self.path.is_empty() {
            return (!path.is_empty()).then_some(path);
        }
        path.strip_prefix(self.as_str())?.strip_prefix('/')
    }

    #[cfg(feature = "source")]
    pub(super) fn is_within(&self, ceiling: &Self) -> bool {
        self.scope() == ceiling.scope()
            && (self == ceiling || ceiling.suffix(self.as_str()).is_some())
    }

    pub(super) fn file(
        &self,
        roots: &PackageRoots,
        relative: &str,
    ) -> Result<AssetUri, InvalidAssetUri> {
        let uri = if self.path.is_empty() {
            roots.resolve(relative)?
        } else {
            roots.resolve(&format_smolstr!("{self}/{relative}"))?
        };
        let directory = Self::of(&uri).ok_or(InvalidAssetUri)?;
        if directory.scope() == self.scope() && self.suffix(uri.as_str()) == Some(relative) {
            Ok(uri)
        } else {
            Err(InvalidAssetUri)
        }
    }
}

impl fmt::Display for AssetDirectory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The authority and result of an asset directory query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetDiscovery {
    /// Complete direct child names, with their exact case and no separators.
    Entries(Vec<String>),
    /// The provider authoritatively reports that the directory is absent.
    Absent,
    /// This provider does not offer authoritative discovery in this scope.
    Unsupported,
    /// Known direct children, but at least one provider layer cannot list the directory.
    Partial(Vec<String>),
    /// Discovery has started and should be retried when the directory changes.
    Pending,
    /// The directory is outside the provider's authorized search space.
    Denied(SmolStr),
    /// Discovery failed for a reason other than a denial or absence.
    Failed(SmolStr),
}

impl AssetDiscovery {
    /// Maximum number of distinct names in one complete listing.
    pub const MAX_ENTRIES: usize = 4096;

    /// Adds known children to a complete directory listing, preserving incomplete or failed states.
    pub fn with_entries(self, additional: impl IntoIterator<Item = String>) -> Self {
        let (entries, exists, partial) = match self {
            Self::Entries(entries) => (entries, true, false),
            Self::Partial(entries) => (entries, true, true),
            Self::Absent => (Vec::new(), false, false),
            other => return other,
        };
        let mut names = BTreeSet::new();
        for entry in entries.into_iter().chain(additional) {
            names.insert(entry);
            if names.len() > Self::MAX_ENTRIES {
                return Self::Failed("asset directory entry limit exceeded".into());
            }
        }
        if partial {
            Self::Partial(names.into_iter().collect())
        } else if names.is_empty() && !exists {
            Self::Absent
        } else {
            Self::Entries(names.into_iter().collect())
        }
    }

    /// Combines listings in provider order. Both layers must be authoritative for a complete list.
    pub fn or_layer(self, other: impl FnOnce() -> Self) -> Self {
        match self {
            Self::Entries(primary) => match other() {
                Self::Entries(fallback) => Self::Entries(primary).with_entries(fallback),
                Self::Absent => Self::Entries(primary),
                Self::Unsupported => Self::Partial(primary),
                Self::Partial(fallback) => Self::Partial(primary).with_entries(fallback),
                other => other,
            },
            Self::Partial(primary) => match other() {
                Self::Entries(fallback) | Self::Partial(fallback) => {
                    Self::Partial(primary).with_entries(fallback)
                }
                Self::Absent | Self::Unsupported => Self::Partial(primary),
                other => other,
            },
            Self::Absent => other(),
            Self::Unsupported => match other() {
                Self::Entries(entries) => Self::Partial(entries),
                Self::Absent => Self::Unsupported,
                other => other,
            },
            other => other,
        }
    }
}

/// File reads and directory membership observed during one source load.
///
/// This includes negative manifest lookups and non-source inputs. Directory change events
/// can invalidate a load even if no previously known asset revision changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AssetWatches {
    pub(crate) files: BTreeSet<AssetUri>,
    pub(super) directories: BTreeSet<AssetDirectory>,
}

impl AssetWatches {
    /// Returns known and attempted file inputs, including negative metadata lookups.
    pub fn files(&self) -> &BTreeSet<AssetUri> {
        &self.files
    }

    /// Returns directory membership inputs, including pending and absent directories.
    pub fn directories(&self) -> &BTreeSet<AssetDirectory> {
        &self.directories
    }
}
