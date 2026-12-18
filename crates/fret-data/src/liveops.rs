//! Generation-fenced asset updates over host-supplied bytes.
//!
//! The overlay owns live revisions. The host owns payload discovery, decoding,
//! and publication to consumers such as renderers and localization providers.

use std::fmt;

use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use thiserror::Error;

use crate::{
    asset::{AssetBytes, AssetUri},
    schema::sha256::digest_bytes,
};

/// The consumer of a staged LiveOps resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum LiveOpsResourceClass {
    /// Image or atlas data.
    Texture = 0,
    /// Font face or collection data.
    Font = 1,
    /// A translation catalog.
    Translation = 2,
    /// Theme and presentation data.
    Theme = 3,
}

impl LiveOpsResourceClass {
    /// All classes in their canonical order.
    pub const ALL: [Self; 4] = [Self::Texture, Self::Font, Self::Translation, Self::Theme];

    const fn mask(self) -> u8 {
        1 << self as u8
    }
}

/// An exact SHA-256 fingerprint of a payload or canonical manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveOpsAssetDigest([u8; 32]);

impl LiveOpsAssetDigest {
    /// Hashes the given bytes with SHA-256.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(digest_bytes(bytes))
    }

    /// Returns the raw digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Encodes the digest as 64 lowercase hexadecimal digits.
    pub fn to_hex(self) -> String {
        self.to_string()
    }

    /// Decodes exactly 64 hexadecimal digits, accepting either letter case.
    pub fn from_hex(hex: &str) -> Result<Self, LiveOpsError> {
        let digits =
            <&[u8; 64]>::try_from(hex.as_bytes()).map_err(|_| LiveOpsError::InvalidHexDigest)?;
        let mut digest = [0; 32];
        for (byte, &[high, low]) in digest.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte = (hex_digit(high)? << 4) | hex_digit(low)?;
        }
        Ok(Self(digest))
    }
}

impl fmt::Display for LiveOpsAssetDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

fn hex_digit(byte: u8) -> Result<u8, LiveOpsError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(LiveOpsError::InvalidHexDigest),
    }
}

/// Per-transaction limits on declared payloads. Defaults allow all classes,
/// up to 256 entries, 64 MiB per entry, and 128 MiB in total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveOpsBudget {
    max_entries: usize,
    max_entry_bytes: usize,
    max_total_bytes: usize,
    allowed_classes: u8,
}

impl Default for LiveOpsBudget {
    fn default() -> Self {
        Self {
            max_entries: 256,
            max_entry_bytes: 64 * 1024 * 1024,
            max_total_bytes: 128 * 1024 * 1024,
            allowed_classes: 0,
        }
        .with_allowed_classes(LiveOpsResourceClass::ALL)
    }
}

impl LiveOpsBudget {
    /// Sets the maximum number of entries.
    #[must_use]
    pub const fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    /// Sets the byte limit for any one payload.
    #[must_use]
    pub const fn with_max_entry_bytes(mut self, max_entry_bytes: usize) -> Self {
        self.max_entry_bytes = max_entry_bytes;
        self
    }

    /// Sets the byte limit for all payloads in one transaction.
    #[must_use]
    pub const fn with_max_total_bytes(mut self, max_total_bytes: usize) -> Self {
        self.max_total_bytes = max_total_bytes;
        self
    }

    /// Sets the allowlist to exactly the supplied classes.
    #[must_use]
    pub fn with_allowed_classes(
        mut self,
        classes: impl IntoIterator<Item = LiveOpsResourceClass>,
    ) -> Self {
        self.allowed_classes = classes
            .into_iter()
            .fold(0, |mask, class| mask | class.mask());
        self
    }

    /// Returns the entry count limit.
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Returns the byte limit for one entry.
    pub const fn max_entry_bytes(&self) -> usize {
        self.max_entry_bytes
    }

    /// Returns the aggregate payload byte limit.
    pub const fn max_total_bytes(&self) -> usize {
        self.max_total_bytes
    }

    /// Returns the allowlist as a mask in resource class order, starting at the low bit.
    pub const fn allowed_classes(&self) -> u8 {
        self.allowed_classes
    }

    /// Returns whether the budget admits this resource class.
    pub const fn allows(&self, class: LiveOpsResourceClass) -> bool {
        self.allowed_classes & class.mask() != 0
    }

    /// Intersects the limits and allowlists, keeping the stricter bounds.
    #[must_use]
    pub fn tighten(&self, stricter: &Self) -> Self {
        Self {
            max_entries: self.max_entries.min(stricter.max_entries),
            max_entry_bytes: self.max_entry_bytes.min(stricter.max_entry_bytes),
            max_total_bytes: self.max_total_bytes.min(stricter.max_total_bytes),
            allowed_classes: self.allowed_classes & stricter.allowed_classes,
        }
    }
}

/// The expected identity and size of an asset in a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOpsPatchEntry {
    uri: AssetUri,
    class: LiveOpsResourceClass,
    digest: LiveOpsAssetDigest,
    byte_len: usize,
    label: Option<SmolStr>,
}

impl LiveOpsPatchEntry {
    /// Declares the expected payload for a normalized URI.
    pub fn new(
        uri: AssetUri,
        class: LiveOpsResourceClass,
        digest: LiveOpsAssetDigest,
        byte_len: usize,
    ) -> Self {
        Self {
            uri,
            class,
            digest,
            byte_len,
            label: None,
        }
    }

    /// Builds a declaration from the exact bytes of a payload.
    pub fn from_payload(uri: AssetUri, class: LiveOpsResourceClass, bytes: &[u8]) -> Self {
        Self::new(
            uri,
            class,
            LiveOpsAssetDigest::from_bytes(bytes),
            bytes.len(),
        )
    }

    /// Assigns an optional logical label such as a locale or font family.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the canonical asset URI.
    pub const fn uri(&self) -> &AssetUri {
        &self.uri
    }

    /// Returns the resource class used for admission and publication.
    pub const fn class(&self) -> LiveOpsResourceClass {
        self.class
    }

    /// Returns the expected SHA-256 digest of the payload.
    pub const fn digest(&self) -> LiveOpsAssetDigest {
        self.digest
    }

    /// Returns the exact expected length of the payload.
    pub const fn byte_len(&self) -> usize {
        self.byte_len
    }

    /// Returns the optional logical label.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }
}

/// A nonempty patch with a unique declaration for each asset URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOpsPatchManifest {
    target_generation: u64,
    expected_base_generation: Option<u64>,
    entries: Vec<LiveOpsPatchEntry>,
}

impl LiveOpsPatchManifest {
    /// Builds a patch, rejecting empty manifests and duplicate URIs.
    pub fn new(
        target_generation: u64,
        entries: impl IntoIterator<Item = LiveOpsPatchEntry>,
    ) -> Result<Self, LiveOpsError> {
        let mut entries: Vec<_> = entries.into_iter().collect();
        if entries.is_empty() {
            return Err(LiveOpsError::EmptyManifest);
        }
        entries.sort_unstable_by(|left, right| left.uri.cmp(&right.uri));
        if let Some([entry, _]) = entries
            .array_windows::<2>()
            .find(|[left, right]| left.uri == right.uri)
        {
            return Err(LiveOpsError::DuplicateEntry(entry.uri.clone()));
        }
        Ok(Self {
            target_generation,
            expected_base_generation: None,
            entries,
        })
    }

    /// Requires the overlay to have this generation at preparation.
    #[must_use]
    pub const fn with_expected_base_generation(mut self, generation: u64) -> Self {
        self.expected_base_generation = Some(generation);
        self
    }

    /// Returns the generation proposed for publication.
    pub const fn target_generation(&self) -> u64 {
        self.target_generation
    }

    /// Returns the required base generation, if one was declared.
    pub const fn expected_base_generation(&self) -> Option<u64> {
        self.expected_base_generation
    }

    /// Returns the entries in canonical URI order.
    pub fn entries(&self) -> &[LiveOpsPatchEntry] {
        &self.entries
    }

    /// Checks declared classes, count, and byte limits before any payload reads.
    pub fn validate_budget(&self, budget: &LiveOpsBudget) -> Result<(), LiveOpsError> {
        let count = self.entries.len();
        if count > budget.max_entries {
            return Err(LiveOpsError::EntryCountExceeded {
                count,
                limit: budget.max_entries,
            });
        }
        let mut total: usize = 0;
        for entry in &self.entries {
            if !budget.allows(entry.class) {
                return Err(LiveOpsError::DisallowedClass {
                    uri: entry.uri.clone(),
                    class: entry.class,
                });
            }
            let bytes = entry.byte_len;
            if bytes > budget.max_entry_bytes {
                return Err(LiveOpsError::EntryBytesExceeded {
                    uri: entry.uri.clone(),
                    bytes,
                    limit: budget.max_entry_bytes,
                });
            }
            total = total
                .checked_add(bytes)
                .ok_or(LiveOpsError::TotalBytesExceeded {
                    bytes: usize::MAX,
                    limit: budget.max_total_bytes,
                })?;
        }
        if total > budget.max_total_bytes {
            return Err(LiveOpsError::TotalBytesExceeded {
                bytes: total,
                limit: budget.max_total_bytes,
            });
        }
        Ok(())
    }

    /// Hashes the generations and sorted declarations with a domain tag and
    /// fixed-width little-endian lengths, including label presence.
    pub fn manifest_digest(&self) -> LiveOpsAssetDigest {
        let mut bytes = b"fret.liveops.manifest.v1\0".to_vec();
        bytes.extend_from_slice(&self.target_generation.to_le_bytes());
        bytes.push(u8::from(self.expected_base_generation.is_some()));
        if let Some(base) = self.expected_base_generation {
            bytes.extend_from_slice(&base.to_le_bytes());
        }
        bytes.extend_from_slice(&(self.entries.len() as u64).to_le_bytes());
        for entry in &self.entries {
            append_text(&mut bytes, entry.uri.as_str());
            bytes.push(entry.class as u8);
            bytes.extend_from_slice(entry.digest.as_bytes());
            bytes.extend_from_slice(&(entry.byte_len as u64).to_le_bytes());
            bytes.push(u8::from(entry.label.is_some()));
            if let Some(label) = &entry.label {
                append_text(&mut bytes, label);
            }
        }
        LiveOpsAssetDigest::from_bytes(&bytes)
    }

    fn validate_generation(&self, current: u64) -> Result<(), LiveOpsError> {
        if self.target_generation <= current {
            return Err(LiveOpsError::GenerationNotAdvancing {
                current,
                target: self.target_generation,
            });
        }
        check_base_generation(self.expected_base_generation, current)
    }
}

fn append_text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
}

fn check_base_generation(expected: Option<u64>, actual: u64) -> Result<(), LiveOpsError> {
    if let Some(expected) = expected
        && expected != actual
    {
        return Err(LiveOpsError::GenerationMismatch { expected, actual });
    }
    Ok(())
}

/// A rejected patch declaration, payload, or publication.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum LiveOpsError {
    /// A manifest must declare at least one entry.
    #[error("LiveOps patch is empty")]
    EmptyManifest,
    /// Target generations must advance the overlay.
    #[error("LiveOps generation {target} must advance past {current}")]
    GenerationNotAdvancing {
        /// The overlay's current generation.
        current: u64,
        /// The requested generation.
        target: u64,
    },
    /// The overlay differs from the expected base.
    #[error("LiveOps expected generation {expected}, found {actual}")]
    GenerationMismatch {
        /// The declared or prepared base generation.
        expected: u64,
        /// The overlay's current generation.
        actual: u64,
    },
    /// Multiple declarations address the same asset URI.
    #[error("duplicate LiveOps entry for {0}")]
    DuplicateEntry(AssetUri),
    /// The host budget excludes this resource class.
    #[error("LiveOps class {class:?} is disallowed for {uri}")]
    DisallowedClass {
        /// The affected asset.
        uri: AssetUri,
        /// The disallowed class.
        class: LiveOpsResourceClass,
    },
    /// Too many entries were declared.
    #[error("LiveOps entry count {count} exceeds limit {limit}")]
    EntryCountExceeded {
        /// Number of declared entries.
        count: usize,
        /// Maximum permitted number.
        limit: usize,
    },
    /// A single entry exceeds the payload size limit.
    #[error("LiveOps entry {uri} declares {bytes} bytes, exceeding limit {limit}")]
    EntryBytesExceeded {
        /// The oversized asset.
        uri: AssetUri,
        /// Declared payload size.
        bytes: usize,
        /// Maximum permitted payload size.
        limit: usize,
    },
    /// The declared payloads exceed the aggregate byte limit.
    #[error("LiveOps patch declares at least {bytes} bytes, exceeding limit {limit}")]
    TotalBytesExceeded {
        /// Total declared bytes, saturated at usize::MAX.
        bytes: usize,
        /// Maximum permitted total payload size.
        limit: usize,
    },
    /// The payload lookup returned no bytes for an entry.
    #[error("missing LiveOps payload for {0}")]
    MissingPayload(AssetUri),
    /// The supplied payload differs in length from its declaration.
    #[error("LiveOps payload {uri} has {actual} bytes, expected {expected}")]
    ByteLengthMismatch {
        /// The mismatched asset.
        uri: AssetUri,
        /// Declared length in bytes.
        expected: usize,
        /// Supplied length in bytes.
        actual: usize,
    },
    /// The supplied payload differs in SHA-256 digest from its declaration.
    #[error("LiveOps payload {uri} has SHA-256 {actual}, expected {expected}")]
    DigestMismatch {
        /// The mismatched asset.
        uri: AssetUri,
        /// Declared SHA-256 digest.
        expected: LiveOpsAssetDigest,
        /// Computed SHA-256 digest.
        actual: LiveOpsAssetDigest,
    },
    /// The hexadecimal input has an invalid length or digit.
    #[error("expected a 64-digit hexadecimal SHA-256 digest")]
    InvalidHexDigest,
    /// The host failed to apply a prepared entry.
    #[error("failed to apply LiveOps {class:?} {uri}: {detail}")]
    ApplyFailed {
        /// The asset being applied.
        uri: AssetUri,
        /// The resource class being applied.
        class: LiveOpsResourceClass,
        /// Host-supplied failure detail.
        detail: SmolStr,
    },
    /// The host failed to revert an entry after an apply error.
    #[error("failed to revert LiveOps {class:?} {uri}: {detail}")]
    RollbackFailed {
        /// The asset being reverted.
        uri: AssetUri,
        /// The resource class being reverted.
        class: LiveOpsResourceClass,
        /// Host-supplied failure detail.
        detail: SmolStr,
    },
}

/// A manifest entry bound to its verified payload.
pub struct LiveOpsStagedEntry {
    entry: LiveOpsPatchEntry,
    bytes: AssetBytes,
}

impl fmt::Debug for LiveOpsStagedEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveOpsStagedEntry")
            .field("entry", &self.entry)
            .finish_non_exhaustive()
    }
}

impl LiveOpsStagedEntry {
    /// Returns the verified asset declaration.
    pub const fn entry(&self) -> &LiveOpsPatchEntry {
        &self.entry
    }

    /// Returns the verified payload.
    pub const fn bytes(&self) -> &AssetBytes {
        &self.bytes
    }
}

/// A verified transaction pinned to the overlay generation at preparation.
#[derive(Debug)]
pub struct PreparedLiveOpsTransaction {
    source_generation: u64,
    target_generation: u64,
    manifest_digest: LiveOpsAssetDigest,
    entries: Vec<LiveOpsStagedEntry>,
}

/// A LiveOps transaction ready for publication.
pub type LiveOpsTransaction = PreparedLiveOpsTransaction;

/// Reports a commit attempt and the generation left active after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveOpsReceipt {
    source_generation: u64,
    committed_generation: u64,
    manifest_digest: LiveOpsAssetDigest,
    changed_classes: Vec<LiveOpsResourceClass>,
    applied_uris: Vec<AssetUri>,
    rolled_back: bool,
    failure: Option<LiveOpsError>,
    rollback_failures: Vec<LiveOpsError>,
}

impl LiveOpsReceipt {
    /// Returns the overlay generation at the start of the commit attempt.
    pub const fn source_generation(&self) -> u64 {
        self.source_generation
    }

    /// Returns the active generation when the attempt ended.
    pub const fn committed_generation(&self) -> u64 {
        self.committed_generation
    }

    /// Returns the submitted manifest's digest.
    pub const fn manifest_digest(&self) -> LiveOpsAssetDigest {
        self.manifest_digest
    }

    /// Returns the classes published by a successful commit, sorted and deduplicated.
    pub fn changed_classes(&self) -> &[LiveOpsResourceClass] {
        &self.changed_classes
    }

    /// Returns successful apply calls in order, including entries later reverted.
    pub fn applied_uris(&self) -> &[AssetUri] {
        &self.applied_uris
    }

    /// Reports whether a failed apply caused the overlay to discard the patch.
    pub const fn rolled_back(&self) -> bool {
        self.rolled_back
    }

    /// Returns the error that prevented publication, if any.
    pub const fn failure(&self) -> Option<&LiveOpsError> {
        self.failure.as_ref()
    }

    /// Reports failures from host revert hooks in rollback order.
    pub fn rollback_failures(&self) -> &[LiveOpsError] {
        &self.rollback_failures
    }
}

/// Live payload overrides and their active generation.
#[derive(Default)]
pub struct LiveOpsOverlay {
    generation: u64,
    entries: FxHashMap<AssetUri, AssetBytes>,
    last_receipt: Option<LiveOpsReceipt>,
}

impl fmt::Debug for LiveOpsOverlay {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveOpsOverlay")
            .field("generation", &self.generation)
            .field("entry_count", &self.entries.len())
            .field("last_receipt", &self.last_receipt)
            .finish()
    }
}

impl LiveOpsOverlay {
    /// Creates an empty overlay over a host-supplied base generation.
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            ..Self::default()
        }
    }

    /// Returns the active generation.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Looks up the currently published override for the URI.
    pub fn get(&self, uri: &AssetUri) -> Option<&AssetBytes> {
        self.entries.get(uri)
    }

    /// Returns the latest commit attempt's receipt.
    pub const fn last_receipt(&self) -> Option<&LiveOpsReceipt> {
        self.last_receipt.as_ref()
    }

    /// Checks the generation, declared budget, and all payload lengths and digests.
    /// The manifest constructor ensures that entries are nonempty and unique.
    pub fn prepare(
        &self,
        manifest: LiveOpsPatchManifest,
        payloads: impl Fn(&AssetUri) -> Option<AssetBytes>,
        budget: &LiveOpsBudget,
    ) -> Result<PreparedLiveOpsTransaction, LiveOpsError> {
        manifest.validate_generation(self.generation)?;
        manifest.validate_budget(budget)?;
        let manifest_digest = manifest.manifest_digest();
        let mut entries = Vec::with_capacity(manifest.entries.len());
        for entry in manifest.entries {
            let bytes = payloads(&entry.uri)
                .ok_or_else(|| LiveOpsError::MissingPayload(entry.uri.clone()))?;
            let actual = bytes.as_ref().len();
            if actual != entry.byte_len {
                return Err(LiveOpsError::ByteLengthMismatch {
                    uri: entry.uri,
                    expected: entry.byte_len,
                    actual,
                });
            }
            let actual = LiveOpsAssetDigest::from_bytes(bytes.as_ref());
            if actual != entry.digest {
                return Err(LiveOpsError::DigestMismatch {
                    uri: entry.uri,
                    expected: entry.digest,
                    actual,
                });
            }
            entries.push(LiveOpsStagedEntry { entry, bytes });
        }
        Ok(PreparedLiveOpsTransaction {
            source_generation: self.generation,
            target_generation: manifest.target_generation,
            manifest_digest,
            entries,
        })
    }

    /// Publishes a prepared transaction to the in-memory overlay.
    pub fn commit(&mut self, prepared: PreparedLiveOpsTransaction) -> LiveOpsReceipt {
        self.commit_with(prepared, |_| Ok(()), |_, _, _| Ok(()))
    }

    /// Applies entries in URI order, then publishes their bytes and generation together.
    /// Preparation pins the base generation even when the manifest omits its fence.
    /// An apply hook returning an error must leave its own entry unchanged. On
    /// failure the revert hook is called for each successful apply in reverse order.
    /// It receives the applied class and previous override, with None signaling removal.
    /// Revert failures are recorded while remaining reverts are still attempted.
    pub fn commit_with(
        &mut self,
        prepared: PreparedLiveOpsTransaction,
        mut apply: impl FnMut(&LiveOpsStagedEntry) -> Result<(), SmolStr>,
        mut revert: impl FnMut(
            &AssetUri,
            LiveOpsResourceClass,
            Option<&AssetBytes>,
        ) -> Result<(), SmolStr>,
    ) -> LiveOpsReceipt {
        let PreparedLiveOpsTransaction {
            source_generation,
            target_generation,
            manifest_digest,
            entries,
        } = prepared;
        let mut receipt = LiveOpsReceipt {
            source_generation: self.generation,
            committed_generation: self.generation,
            manifest_digest,
            changed_classes: Vec::new(),
            applied_uris: Vec::new(),
            rolled_back: false,
            failure: None,
            rollback_failures: Vec::new(),
        };
        if let Err(error) = check_base_generation(Some(source_generation), self.generation) {
            receipt.failure = Some(error);
            return self.record(receipt);
        }
        receipt.applied_uris.reserve(entries.len());
        for (index, staged) in entries.iter().enumerate() {
            let entry = &staged.entry;
            if let Err(detail) = apply(staged) {
                receipt.rolled_back = true;
                receipt.failure = Some(LiveOpsError::ApplyFailed {
                    uri: entry.uri.clone(),
                    class: entry.class,
                    detail,
                });
                for staged in entries[..index].iter().rev() {
                    let applied = &staged.entry;
                    if let Err(detail) = revert(&applied.uri, applied.class, self.get(&applied.uri))
                    {
                        receipt
                            .rollback_failures
                            .push(LiveOpsError::RollbackFailed {
                                uri: applied.uri.clone(),
                                class: applied.class,
                                detail,
                            });
                    }
                }
                return self.record(receipt);
            }
            receipt.applied_uris.push(entry.uri.clone());
        }

        let mut classes = 0;
        for LiveOpsStagedEntry { entry, bytes } in entries {
            classes |= entry.class.mask();
            self.entries.insert(entry.uri, bytes);
        }
        self.generation = target_generation;
        receipt.committed_generation = target_generation;
        receipt.changed_classes = LiveOpsResourceClass::ALL
            .into_iter()
            .filter(|class| classes & class.mask() != 0)
            .collect();
        self.record(receipt)
    }

    fn record(&mut self, receipt: LiveOpsReceipt) -> LiveOpsReceipt {
        self.last_receipt = Some(receipt.clone());
        receipt
    }
}

/// Host invalidations implied by a committed LiveOps update.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveOpsReloadPlan(u8);

impl LiveOpsReloadPlan {
    /// Maps the published classes in a commit receipt to their consumers.
    pub fn from_receipt(receipt: &LiveOpsReceipt) -> Self {
        Self(
            receipt
                .changed_classes()
                .iter()
                .fold(0, |mask, class| mask | class.mask()),
        )
    }

    /// Rebind textures or atlases through the host's resource publications.
    pub const fn refresh_textures(self) -> bool {
        self.0 & LiveOpsResourceClass::Texture.mask() != 0
    }

    /// Refresh font registrations and invalidate text measurements.
    pub const fn invalidate_font_metrics(self) -> bool {
        self.0 & LiveOpsResourceClass::Font.mask() != 0
    }

    /// Refresh translation providers and advance the locale revision.
    pub const fn refresh_translations(self) -> bool {
        self.0 & LiveOpsResourceClass::Translation.mask() != 0
    }

    /// Refresh theme sources and reload affected presentation.
    pub const fn reload_theme(self) -> bool {
        self.0 & LiveOpsResourceClass::Theme.mask() != 0
    }
}
