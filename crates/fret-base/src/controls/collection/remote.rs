use super::*;

/// A settled collection update. The host can supply localized messages without
/// exposing the query or any item text to its formatter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CollectionAnnouncement {
    /// Number of matching candidates, excluding selected-tag metadata.
    ResultsAvailable {
        /// Full count, including options outside the mounted window.
        count: usize,
    },
}

impl Default for CollectionAnnouncement {
    fn default() -> Self {
        Self::ResultsAvailable { count: 0 }
    }
}

type Format = dyn Fn(CollectionAnnouncement) -> String + Send + Sync;

#[derive(Default)]
pub(crate) struct AnnouncementFormatter(Option<Box<Format>>);

impl std::fmt::Debug for AnnouncementFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnnouncementFormatter")
            .field("custom", &self.0.is_some())
            .finish()
    }
}

impl AnnouncementFormatter {
    pub(super) fn results(&self, count: usize) -> String {
        if let Some(format) = &self.0 {
            return format(CollectionAnnouncement::ResultsAvailable { count });
        }
        match count {
            1 => "1 result available".to_owned(),
            n => format!("{n} results available"),
        }
    }
}

impl BaseRuntime {
    /// Installs the formatter used by this runtime's editable collections.
    pub fn set_announcement_formatter(
        &mut self,
        format: impl Fn(CollectionAnnouncement) -> String + Send + Sync + 'static,
    ) {
        self.floating.announcements.0 = Some(Box::new(format));
    }

    /// Restores the built-in English messages.
    pub fn clear_announcement_formatter(&mut self) {
        self.floating.announcements.0 = None;
    }
}

#[derive(Debug, Default)]
pub(super) struct RemoteResults {
    pub(super) revision: Option<u64>,
    pub(super) versioned: bool,
    pub(super) stale_delivery: bool,
    pub(super) loading: bool,
    pub(super) error: bool,
    pub(super) announce: bool,
}

impl RemoteResults {
    pub(super) fn configure(&mut self, props: &TypedProps<impl Fn(&str) -> UiValue>, query: u64) {
        let revision = props.u64("results-revision");
        // Reject malformed and future tokens too. In particular, a future
        // delivery cannot become valid just because typing catches up with it.
        let bound = !matches!(props.raw("results-revision"), UiValue::Null);
        self.versioned |= bound;
        self.stale_delivery = bound && revision != Some(query);
        if self.stale_delivery {
            return;
        }
        let loading = props.bool("loading", false);
        let error = props.bool("error", false);
        self.announce |=
            loading || error || revision.is_some_and(|r| self.revision != Some(r) && query != 0);
        self.loading = loading;
        self.error = error;
        if revision.is_some() {
            self.revision = revision;
        }
    }
}

#[derive(Debug)]
pub(super) struct ChipMetadata {
    label: SmolStr,
    removable: bool,
    pub(super) reason: Option<SmolStr>,
}

impl Collection {
    /// Monotonic token for the committed query. Capture this with the query
    /// when starting a search and return it as results_revision with its rows.
    /// Preedit does not advance the token. Revision zero denotes initial results.
    pub fn query_revision(&self) -> u64 {
        self.query_revision
    }

    /// The last accepted remote revision, or None for an unversioned source.
    pub fn results_revision(&self) -> Option<u64> {
        self.remote.revision
    }

    /// True while the host is loading or a matching response is outstanding.
    pub fn loading(&self) -> bool {
        self.remote.loading
            || self.remote.versioned && self.remote.revision != Some(self.query_revision)
    }

    /// Whether the current batch failed. A pending newer query supersedes that error.
    pub fn results_error(&self) -> bool {
        self.remote.error && !self.loading()
    }

    pub(super) fn blocked(&self) -> bool {
        self.loading() || self.remote.error
    }

    // A skin mounts chip parts in value order. selected_items contains records
    // keyed by id, independent of the option parts and their logical topology.
    pub(super) fn configure_chips(&mut self, source: UiValue) {
        self.selected_items.clear();
        for item in source.as_list().unwrap_or_default() {
            let Some(fields) = item.as_object() else {
                continue;
            };
            let Some(key) = fields.get("id").and_then(RowKey::from_value) else {
                continue;
            };
            let Some(label) = fields.get("label").and_then(UiValue::as_str) else {
                continue;
            };
            let reason = fields
                .get("reason")
                .and_then(UiValue::as_str)
                .filter(|s| !s.is_empty())
                .map(SmolStr::new);
            let removable = fields
                .get("removable")
                .and_then(UiValue::as_bool)
                .unwrap_or(true)
                && fields.get("disabled").and_then(UiValue::as_bool) != Some(true);
            self.selected_items.insert(
                key,
                ChipMetadata {
                    label: label.into(),
                    removable,
                    reason,
                },
            );
        }
    }

    pub(super) fn item_label(&self, key: &RowKey) -> Option<&SmolStr> {
        self.selected_items
            .get(key)
            .map(|item| &item.label)
            .or_else(|| self.indices.get(key).map(|&index| &self.items[index].label))
    }

    pub(super) fn removable(&self, tree: &UiTree, key: &RowKey) -> bool {
        self.selected_items
            .get(key)
            .is_none_or(|item| item.removable)
            && self.parts.chips.get(key).is_none_or(|&node| {
                !tree
                    .pseudo_state(node)
                    .intersects(P::DISABLED | P::READ_ONLY)
            })
    }
}
