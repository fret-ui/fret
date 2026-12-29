use std::hash::{Hash, Hasher};

use super::*;

/// A settled collection update. The host can supply localized messages without
/// exposing the query or any item text to its formatter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CollectionAnnouncement {
    /// Number of matching candidates, excluding selected-tag metadata.
    #[non_exhaustive]
    ResultsAvailable {
        /// Full count, including options outside the mounted window.
        count: usize,
    },
    /// The host failed to load the current page.
    LoadFailed,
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
    fn format(&self, locale: Option<&str>, message: CollectionAnnouncement) -> String {
        if let Some(format) = &self.0 {
            return format(message);
        }
        let language = locale
            .unwrap_or_default()
            .split(['-', '_'])
            .next()
            .unwrap_or_default();
        let (singular, plural, failure) = if language.eq_ignore_ascii_case("fr") {
            (
                "résultat disponible",
                "résultats disponibles",
                "Échec du chargement des résultats",
            )
        } else if language.eq_ignore_ascii_case("de") {
            (
                "Ergebnis verfügbar",
                "Ergebnisse verfügbar",
                "Ergebnisse konnten nicht geladen werden",
            )
        } else {
            (
                "result available",
                "results available",
                "Failed to load results",
            )
        };
        match message {
            CollectionAnnouncement::ResultsAvailable { count } => {
                let phrase = if count == 1 || (count == 0 && language.eq_ignore_ascii_case("fr")) {
                    singular
                } else {
                    plural
                };
                format!("{count} {phrase}")
            }
            CollectionAnnouncement::LoadFailed => failure.to_owned(),
        }
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn queue_collection_ime_announcement(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        input: NodeId,
    ) {
        if tree.semantic_flags(input).contains(F::SECRET) {
            return;
        }
        if let Some(revision) = self
            .collection(id)
            .filter(|current| {
                current.editable()
                    && current.parts.input == Some(input)
                    && current.open.presented
                    && !current.exiting
            })
            .map(Collection::query_revision)
        {
            self.queue_ime_announcement(id, revision);
        }
    }

    pub(super) fn queue_ime_announcement(&mut self, id: ControlId, revision: u64) {
        if let Some((_, pending)) = self
            .active
            .pending_ime_announcements
            .iter_mut()
            .find(|(pending_id, _)| *pending_id == id)
        {
            *pending = revision;
        } else {
            self.active.pending_ime_announcements.push((id, revision));
        }
    }

    pub(super) fn clear_pending_ime_announcement(&mut self, id: ControlId) {
        self.active
            .pending_ime_announcements
            .retain(|(pending_id, _)| *pending_id != id);
    }

    pub(in crate::runtime) fn settle_ime_announcements_for_mount(
        &mut self,
        tree: &mut UiTree,
        instance: fret_data::patch::InstanceId,
    ) {
        if self.active.pending_ime_announcements.is_empty()
            || self.owner.is_none_or(|(owner, _)| owner != tree.id())
        {
            return;
        }
        let mut index = 0;
        while index < self.active.pending_ime_announcements.len() {
            let (id, revision) = self.active.pending_ime_announcements[index];
            let Some(control) = self.controls.get_mut(id) else {
                self.active.pending_ime_announcements.remove(index);
                continue;
            };
            if control.mount_instance != Some(instance) {
                index += 1;
                continue;
            }
            self.active.pending_ime_announcements.remove(index);
            if let Behavior::Collection(collection) = &mut control.behavior {
                if collection.exiting || !collection.open_state(tree).presented {
                    collection.remote.failure_pending = false;
                } else if collection.query_revision() == revision {
                    collection.sync_announcement(
                        tree,
                        control.root,
                        &self.floating.announcements,
                        false,
                    );
                }
            }
        }
    }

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
    rejected_future: Option<(u64, Vec<RowKey>)>,
    pub(super) last_settled_highlight_key: Option<RowKey>,
    pub(super) ordered_keys: Option<u64>,
    last_settled: Option<SettledResults>,
    pub(super) failure: Option<SmolStr>,
    pub(super) failure_pending: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct SettledResults {
    revision: u64,
    count: usize,
    ordered_keys: u64,
}

impl RemoteResults {
    pub(super) fn configure(
        &mut self,
        props: TypedProps<impl Fn(&str) -> UiValue>,
        query: u64,
        declarative: bool,
        page_keys: impl FnOnce() -> Vec<RowKey>,
    ) {
        if declarative {
            self.versioned = true;
            let revision = props.u64("results-revision");
            // Re-evaluating an unrelated binding is not a new delivery. Only a
            // different token or a new keyed page can replace an early response.
            if let Some(token) = revision.filter(|&r| r > query) {
                self.rejected_future = Some((token, page_keys()));
                self.stale_delivery = true;
                return;
            }
            self.stale_delivery = revision != Some(query)
                || self
                    .rejected_future
                    .as_ref()
                    .is_some_and(|(token, keys)| *token == query && *keys == page_keys());
            if self.stale_delivery {
                return;
            }
            self.rejected_future = None;
            self.revision = revision;
        }
        self.loading = props.bool("loading", false);
        self.error = props.bool("error", false);
    }
}

impl Collection {
    pub(in crate::runtime) fn input_part(&self) -> Option<NodeId> {
        self.parts.input
    }

    pub(in crate::runtime) fn clear_pending_failure(&mut self) {
        self.remote.failure_pending = false;
    }

    pub(super) fn sync_announcement(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        formatter: &AnnouncementFormatter,
        defer: bool,
    ) {
        if !self.editable() {
            return;
        }
        let failed = self.results_error();
        if failed && self.remote.failure.is_none() {
            // The error description may be visible before an IME-safe announcement.
            self.remote.failure_pending = self.open.presented;
            self.remote.failure = Some(
                formatter
                    .format(tree.root_locale(), CollectionAnnouncement::LoadFailed)
                    .into(),
            );
        } else if !failed {
            self.remote.failure_pending = false;
            self.remote.failure = None;
        }
        if !self.open.presented {
            self.remote.failure_pending = false;
        }
        if defer || self.loading() || self.composing(tree) {
            return;
        }
        let message = if let Some(failure) = &self.remote.failure {
            if !std::mem::take(&mut self.remote.failure_pending) || !self.open.presented {
                return;
            }
            failure.to_string()
        } else {
            let ordered_keys = *self.remote.ordered_keys.get_or_insert_with(|| {
                let mut hash = rustc_hash::FxHasher::default();
                if self.kind == ControlKind::CommandPalette && !self.authored_palette {
                    for result in &self.results {
                        result.action.hash(&mut hash);
                    }
                } else if let Some(visible) = &self.visible {
                    for &index in visible {
                        self.items[index].key.hash(&mut hash);
                    }
                } else {
                    for item in &self.items {
                        item.key.hash(&mut hash);
                    }
                }
                hash.finish()
            });
            let count = self.result_count();
            let settled = SettledResults {
                revision: self.query_revision,
                count,
                ordered_keys,
            };
            if self.remote.last_settled.as_ref() == Some(&settled) {
                return;
            }
            let initial = self.remote.last_settled.replace(settled).is_none();
            if !self.open.presented || initial && !self.querying && self.query_revision == 0 {
                return;
            }
            formatter.format(
                tree.root_locale(),
                CollectionAnnouncement::ResultsAvailable { count },
            )
        };
        tree.announce(
            tree.interaction_root(root),
            message,
            fret_core::semantics::LiveRegion::Polite,
        );
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ItemMetadata {
    pub(super) keywords: SmallVec<[SmolStr; 4]>,
    pub(super) always_visible: bool,
}

#[derive(Debug)]
pub(super) struct ChipMetadata {
    pub(super) label: Option<SmolStr>,
    removable: bool,
    pub(super) reason: Option<SmolStr>,
}

pub(super) fn push_keywords_from_text(text: &str, out: &mut SmallVec<[SmolStr; 4]>) {
    for token in text
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|token| !token.is_empty())
    {
        if !out.iter().any(|existing| existing.as_str() == token) {
            out.push(SmolStr::new(token));
        }
    }
}

fn collect_item_metadata(entries: &[UiValue], target: &mut FxHashMap<RowKey, ItemMetadata>) {
    for entry in entries {
        let Some(fields) = entry.as_object() else {
            continue;
        };
        if let Some(nested) = fields.get("items").and_then(UiValue::as_list) {
            collect_item_metadata(nested, target);
            continue;
        }
        let Some(key) = fields.get("id").and_then(RowKey::from_value) else {
            continue;
        };
        let mut keywords = SmallVec::<[SmolStr; 4]>::new();
        if let Some(value) = fields.get("keywords") {
            if let Some(text) = value.as_str() {
                push_keywords_from_text(text, &mut keywords);
            } else if let Some(list) = value.as_list() {
                for alias in list.iter().filter_map(UiValue::as_str) {
                    let trimmed = alias.trim();
                    if !trimmed.is_empty()
                        && !keywords.iter().any(|existing| existing.as_str() == trimmed)
                    {
                        keywords.push(SmolStr::new(trimmed));
                    }
                }
            }
        }
        let always_visible = fields
            .get("always_visible")
            .and_then(UiValue::as_bool)
            .unwrap_or(false);
        if !keywords.is_empty() || always_visible {
            target.insert(
                key,
                ItemMetadata {
                    keywords,
                    always_visible,
                },
            );
        }
    }
}

impl Collection {
    fn rebuild_item_metadata(&mut self) -> bool {
        let mut merged = self.root_item_metadata.clone();
        for (key, part_meta) in &self.part_item_metadata {
            let entry = merged.entry(key.clone()).or_default();
            entry.always_visible |= part_meta.always_visible;
            for keyword in &part_meta.keywords {
                if !entry.keywords.iter().any(|existing| existing == keyword) {
                    entry.keywords.push(keyword.clone());
                }
            }
        }
        if merged == self.item_metadata {
            return false;
        }
        self.item_metadata = merged;
        true
    }

    pub(super) fn configure_item_metadata(&mut self, source: UiValue) -> bool {
        let mut next = FxHashMap::default();
        if let Some(list) = source.as_list() {
            collect_item_metadata(list, &mut next);
        }
        if next == self.root_item_metadata {
            return false;
        }
        self.root_item_metadata = next;
        self.rebuild_item_metadata()
    }

    pub(super) fn configure_part_item_metadata(
        &mut self,
        next: FxHashMap<RowKey, ItemMetadata>,
    ) -> bool {
        if next == self.part_item_metadata {
            return false;
        }
        self.part_item_metadata = next;
        self.rebuild_item_metadata()
    }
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
        self.remote.stale_delivery
            || self.remote.loading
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
        self.has_chip_metadata |= source.as_list().is_some();
        // An omitted record withdraws its label, never an explicit denial.
        self.selected_items.retain(|key, item| {
            item.label = None;
            !item.removable && self.selection.contains(key)
        });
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
                    label: Some(label.into()),
                    removable,
                    reason,
                },
            );
        }
    }

    pub(super) fn item_label(&self, key: &RowKey) -> Option<&SmolStr> {
        self.selected_items
            .get(key)
            .and_then(|item| item.label.as_ref())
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
