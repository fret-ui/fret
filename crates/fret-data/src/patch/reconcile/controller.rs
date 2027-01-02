use super::*;
use crate::patch::ThemeStack;
use crate::runtime::mount::BundleCandidate;
use fret_core::NodeStyle;

/// Controller integration at the two sides of mount admission.
/// `stage` runs against journaled values. `commit` installs controller state after admission.
#[doc(hidden)]
pub trait MountPublication {
    /// Checks the settled replacement before any retained nodes are published.
    fn validate_candidate(
        &mut self,
        _current: &MountedBundle,
        _candidate: &MountedBundle,
    ) -> std::result::Result<(), crate::runtime::BundleError> {
        Ok(())
    }

    /// Whether preparation can inspect just the first row of a fresh, inert
    /// display loop. Opt in only if omitted rows cannot affect any decision.
    /// A separate admission hook always receives a fully expanded candidate.
    fn allows_deferred_display_staging(&self) -> bool {
        false
    }

    /// Stage this wired part before expanding its children on replacement or first appearance.
    /// `prepare` can then suspend the body before it consumes the mount budget.
    fn defer_reload_children(&self, _controller: u8, _role: &str) -> bool {
        false
    }

    fn pending(&self, _tree: &UiTree, _store: &DataStore, _mount: &MountedBundle) -> bool {
        false
    }

    fn stage(
        &mut self,
        _tree: &UiTree,
        _store: &mut DataStore,
        _mount: &MountedBundle,
        _settlements: &[crate::frame::EditSettlement],
    ) {
    }

    fn prepare(
        &mut self,
        _tree: &UiTree,
        _store: &mut DataStore,
        _mount: &MountedBundle,
        _candidate: ControllerCandidate<'_>,
        _edits: &mut ControllerProjections<'_>,
    ) {
    }

    fn retained_output(
        &self,
        _mount: &MountedBundle,
        _node: NodeId,
        _name: &str,
    ) -> Option<UiValue> {
        None
    }

    fn admission(&mut self, _mount: &MountedBundle) -> Option<&mut dyn MountAdmission> {
        None
    }

    fn has_resident_mounts(&self, _mount: &MountedBundle, _reloading: bool) -> bool {
        false
    }

    fn prepare_resident_mounts(
        &mut self,
        _tree: &mut UiTree,
        _store: &mut DataStore,
        _mount: &MountedBundle,
        _candidate: &ResidentMountCandidate<'_>,
    ) -> Result<SmallVec<[NodeId; 4]>> {
        Ok(SmallVec::new())
    }

    fn publish_resident_mounts(
        &mut self,
        _tree: &mut UiTree,
        _store: &mut DataStore,
        _mount: &MountedBundle,
    ) {
    }

    fn try_publish_resident_mounts(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<()> {
        self.publish_resident_mounts(tree, store, mount);
        Ok(())
    }

    fn commit(
        &mut self,
        _tree: &mut UiTree,
        _store: &mut DataStore,
        _mount: &mut MountedBundle,
        _retirements: &[NodeId],
        _settlements: &[crate::frame::EditSettlement],
    ) {
    }

    fn try_commit(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        retirements: &[NodeId],
        settlements: &[crate::frame::EditSettlement],
    ) -> Result<()> {
        self.commit(tree, store, mount, retirements, settlements);
        Ok(())
    }
}

impl MountPublication for () {
    fn allows_deferred_display_staging(&self) -> bool {
        true
    }
}

/// Lets a kit validate typed parts before reload and install bindings after publication.
pub trait MountAdmission {
    /// Reads the candidate while the old controller and tree bindings are still live.
    /// Store access is for evaluating candidate properties. Do not mutate live bindings here.
    fn prepare(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        candidate: &ResidentMountCandidate<'_>,
    ) -> Result<()>;

    /// Installs the prepared state after successful publication.
    fn commit(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
    );
}

#[doc(hidden)]
pub struct ResidentMountCandidate<'a> {
    pub(super) mount: &'a MountedBundle,
    pub(super) program: &'a Arc<CompiledModule>,
    pub(super) bundle: Option<BundleCandidate<'a>>,
    pub(super) reloading: bool,
}

impl std::fmt::Debug for ResidentMountCandidate<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResidentMountCandidate")
            .field("root", &self.mount.root())
            .field("reloading", &self.reloading)
            .finish_non_exhaustive()
    }
}

impl ResidentMountCandidate<'_> {
    pub fn reloading(&self) -> bool {
        self.reloading
    }

    pub fn has_tree(&self) -> bool {
        self.bundle.is_some_and(BundleCandidate::is_rebuilt)
    }

    pub fn program(&self) -> &Arc<CompiledModule> {
        self.program
    }

    pub fn retains(&self, node: NodeId) -> bool {
        self.bundle.map_or_else(
            || self.mount.is_live_node(node),
            |bundle| bundle.staged(node).is_some(),
        )
    }

    pub fn property(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        id: NodeId,
        name: &str,
    ) -> Option<UiValue> {
        let bundle = self.bundle_view(tree)?;
        bundle.property(store, bundle.staged(id)?, name)
    }

    pub fn resolve_entry_template(&self, id: NodeId, name: &str) -> Option<&str> {
        if let Some(bundle) = self.bundle {
            return resolve_bundle_row_template(
                self.program,
                bundle.mount(),
                bundle.staged(id)?,
                name,
            );
        }
        self.mount.resolve_entry_template(id, name)
    }

    pub fn row_themes(&self, id: NodeId) -> ThemeStack {
        self.bundle.map_or_else(
            || self.mount.row_theme_names(id),
            |bundle| {
                bundle
                    .staged(id)
                    .map_or_else(ThemeStack::default, |id| bundle.mount().row_theme_names(id))
            },
        )
    }

    pub fn controllers<'a>(
        &'a self,
        tree: &'a UiTree,
        tag: &'a str,
    ) -> impl Iterator<Item = ControllerCandidate<'a>> {
        let mut pending: SmallVec<[_; 16]> = self
            .bundle_view(tree)
            .into_iter()
            .flat_map(|bundle| ControllerCandidate::bundle_roots(bundle, Some(self.program)).rev())
            .collect();
        std::iter::from_fn(move || {
            while let Some(node) = pending.pop() {
                pending.extend(node.children().rev());
                if node.tag() == tag {
                    return Some(node);
                }
            }
            None
        })
    }

    fn bundle_view<'a>(&'a self, tree: &'a UiTree) -> Option<BundleCandidate<'a>> {
        self.bundle
            .or_else(|| Some(BundleCandidate::retained(self.mount, tree)))
    }

    /// Resolves the retained root and the candidate's direction declarations before
    /// admitting a nested mount.
    pub fn effective_rtl(
        &self,
        _tree: &UiTree,
        _store: &mut DataStore,
        node: &ControllerCandidate<'_>,
    ) -> bool {
        node.bundle
            .tree()
            .resolved_layout_direction(node.id)
            .is_rtl()
    }
}

pub(super) fn resolve_bundle_row_template<'a>(
    program: &'a CompiledModule,
    bundle: &crate::runtime::MountedBundle,
    id: NodeId,
    name: &str,
) -> Option<&'a str> {
    if let Some(site) = bundle.node_source_key(id)
        && let Some(entries) = program.bundle_row_templates.get(&site)
    {
        return entries.get(name).map(SmolStr::as_str);
    }
    #[cfg(feature = "source")]
    if let Some(compilation) = program.source.compilation.as_deref() {
        let file = bundle_source_span(program, bundle, id)
            .unwrap_or_default()
            .file_id;
        let root_file = compilation.standalone_file.unwrap_or(0);
        let key = SmolStr::new(name);
        if let Some(entry) = compilation.row_templates.get(&(file, key.clone())) {
            return Some(entry.as_str());
        }
        if file != root_file
            && name.contains("::")
            && let Some(entry) = compilation.row_templates.get(&(root_file, key))
        {
            return Some(entry.as_str());
        }
        if file == root_file {
            return program.entry_template_name(name);
        }
        return None;
    }
    program.entry_template_name(name)
}

fn bundle_source_span(
    program: &CompiledModule,
    bundle: &crate::runtime::MountedBundle,
    id: NodeId,
) -> Option<Span> {
    program
        .source
        .compiled_node_span(bundle.node_source_key(id)?)
}

#[doc(hidden)]
pub struct ControllerCandidate<'a> {
    bundle: BundleCandidate<'a>,
    id: NodeId,
    pub(super) previous: Option<NodeId>,
    retained_ancestor: NodeId,
    program: Option<&'a CompiledModule>,
}

impl std::fmt::Debug for ControllerCandidate<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControllerCandidate")
            .field("tag", &self.tag())
            .field("previous", &self.previous)
            .finish_non_exhaustive()
    }
}

/// The live node assigned to a prepared controller or part in Phase B.
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct ControllerAnchor(pub(super) Arc<OnceLock<NodeId>>);

impl ControllerAnchor {
    pub fn node(&self) -> Option<NodeId> {
        self.0.get().copied()
    }
}

impl<'a> ControllerCandidate<'a> {
    pub(super) fn bundle_roots(
        bundle: BundleCandidate<'a>,
        program: Option<&'a CompiledModule>,
    ) -> impl DoubleEndedIterator<Item = Self> + 'a {
        Self::bundle_children(
            bundle,
            program,
            bundle.mount().root(),
            bundle.retained_root(),
        )
    }

    fn bundle_children(
        bundle: BundleCandidate<'a>,
        program: Option<&'a CompiledModule>,
        parent: NodeId,
        retained_parent: NodeId,
    ) -> impl DoubleEndedIterator<Item = Self> + 'a {
        bundle
            .tree()
            .children(parent)
            .iter()
            .filter(move |&&id| bundle.mount().is_live_node(id))
            .map(move |&id| {
                let previous = bundle.previous(id);
                Self {
                    bundle,
                    id,
                    previous,
                    retained_ancestor: previous.unwrap_or(retained_parent),
                    program,
                }
            })
    }

    pub fn tag(&self) -> &str {
        self.bundle.mount().tag(self.id).unwrap_or_default()
    }

    pub fn key(&self) -> Option<&str> {
        self.bundle.tree().key(self.id)
    }

    pub fn text_content(&self) -> Option<&'a str> {
        self.bundle
            .tree()
            .text_content(self.id)
            .map(fret_core::text::TextContent::as_str)
    }

    pub fn is_part(&self, part: &str) -> bool {
        self.part() == Some(part)
    }

    pub fn has_ancestor_part_within(&self, root: &Self, part: &str) -> bool {
        if self.id == root.id {
            return false;
        }
        std::iter::successors(self.bundle.tree().parent(self.id), |&id| {
            (id != root.id)
                .then(|| self.bundle.tree().parent(id))
                .flatten()
        })
        .take_while(|&id| id != root.id)
        .any(|id| self.bundle.mount().controller_part(id) == Some(part))
    }

    fn part(&self) -> Option<&str> {
        self.bundle.mount().controller_part(self.id)
    }

    /// Authored parts in presentation order, stopping at nested controller and host boundaries.
    pub fn owned_parts<'b>(
        &'b self,
        _tree: &'a UiTree,
        _mount: &'a MountedBundle,
    ) -> impl Iterator<Item = Self> + 'b {
        self.bundle_parts()
    }

    #[doc(hidden)]
    pub fn bundle_parts(&self) -> impl Iterator<Item = Self> + '_ {
        let controller_id = self.controller_id();
        let owner = self.id;
        let mut pending: SmallVec<[(Self, bool); 8]> =
            self.children().rev().map(|child| (child, false)).collect();
        std::iter::from_fn(move || {
            while let Some((part, crossed_other)) = pending.pop() {
                let is_same = controller_id != 0 && part.is_part_boundary_for(controller_id);
                let is_any = part.is_part_boundary();
                if part.tag() != "host_slot" && !is_same {
                    let next_crossed = crossed_other || is_any;
                    pending.extend(part.children().rev().map(|child| (child, next_crossed)));
                }
                if part.part().is_some()
                    && (!crossed_other || self.bundle.mount().wire_owner(part.id) == Some(owner))
                {
                    return Some(part);
                }
            }
            None
        })
    }

    fn is_part_boundary(&self) -> bool {
        self.bundle
            .mount()
            .registered_tags()
            .iter()
            .any(|tag| tag.tag == self.tag() && tag.is_part_boundary())
    }

    fn is_part_boundary_for(&self, controller_id: u8) -> bool {
        self.bundle.mount().registered_tags().iter().any(|tag| {
            tag.tag == self.tag() && tag.is_part_boundary() && tag.wire_id() == controller_id
        })
    }

    fn controller_id(&self) -> u8 {
        self.bundle.mount().wire_attachment(self.id).map_or_else(
            || {
                self.bundle
                    .mount()
                    .registered_tags()
                    .iter()
                    .find(|tag| tag.tag == self.tag() && tag.is_part_boundary())
                    .map_or(0, |tag| tag.wire_id())
            },
            |wire| wire.controller_id(),
        )
    }

    fn children(&self) -> impl DoubleEndedIterator<Item = Self> + 'a + use<'a> {
        Self::bundle_children(self.bundle, self.program, self.id, self.retained_ancestor)
    }

    pub fn span(&self) -> Span {
        self.program
            .and_then(|program| bundle_source_span(program, self.bundle.mount(), self.id))
            .unwrap_or_default()
    }

    pub fn previous(&self) -> Option<NodeId> {
        self.previous
    }

    /// A retained node may have new writebacks or wiring that retire its interaction session.
    pub fn resets_session(&self) -> bool {
        self.previous
            .is_some_and(|node| self.bundle.resets_session(node))
    }

    /// Checks staged display and disabled state along the candidate's entire branch.
    pub fn is_available(&self) -> bool {
        self.bundle.tree().is_available(self.id)
    }

    /// Returns this node's retained identity or its nearest retained candidate ancestor.
    pub fn retained_ancestor(&self) -> NodeId {
        self.retained_ancestor
    }

    pub fn anchor(&self) -> ControllerAnchor {
        ControllerAnchor(self.bundle.anchor(self.id))
    }

    pub fn is_host_container(&self) -> bool {
        self.bundle.mount().is_host_container(self.id)
    }

    pub fn resolve_entry_template(&self, name: &str) -> Option<&str> {
        resolve_bundle_row_template(self.program?, self.bundle.mount(), self.id, name)
    }

    pub fn row_themes(&self) -> ThemeStack {
        self.bundle.mount().row_theme_names(self.id)
    }

    /// Returns the nearest scroll viewport and its candidate height on the path to a part.
    pub fn vertical_scroll_viewport(
        &self,
        part: &Self,
        _tree: &'a UiTree,
        _mount: &'a MountedBundle,
        _store: &mut DataStore,
    ) -> Option<(Option<NodeId>, Option<fret_core::layout::AxisSizing>)> {
        let resolve_percent = |tree: &UiTree, viewport: NodeId| {
            use fret_core::layout::{AxisSizing, Length};
            let style = tree.style(viewport)?;
            let raw = style.h.or_else(|| {
                (style.height != Length::Auto).then_some(AxisSizing::Length(style.height))
            });
            let percent_of = |sizing: Option<AxisSizing>| match sizing {
                Some(AxisSizing::Length(Length::Percent(p))) if p.is_finite() && p > 0.0 => Some(p),
                _ => None,
            };
            let definite_px = |s: &NodeStyle| match s.h {
                Some(AxisSizing::Length(Length::Px(px))) if px.is_finite() && px > 0.0 => Some(px),
                None => match s.height {
                    Length::Px(px) if px.is_finite() && px > 0.0 => Some(px),
                    _ => None,
                },
                _ => None,
            };
            let Some(mut child_percent) = percent_of(raw) else {
                return raw;
            };
            let mut chain = [(viewport, 0.0f32); 16];
            let mut len = 0usize;
            let mut cursor = viewport;
            let base_px = loop {
                if len == chain.len() {
                    return raw;
                }
                let Some(parent_id) = tree.parent(cursor) else {
                    return raw;
                };
                let Some(parent_style) = tree.style(parent_id) else {
                    return raw;
                };
                chain[len] = (parent_id, child_percent);
                len += 1;
                if let Some(px) = definite_px(&parent_style) {
                    break px;
                }
                let parent_raw = parent_style.h.or_else(|| {
                    (parent_style.height != Length::Auto)
                        .then_some(AxisSizing::Length(parent_style.height))
                });
                let Some(next_percent) = percent_of(parent_raw) else {
                    return raw;
                };
                cursor = parent_id;
                child_percent = next_percent;
            };
            let inset = |len: Length| match len {
                Length::Px(px) if px.is_finite() => px.max(0.0),
                _ => 0.0,
            };
            let mut resolved = base_px;
            for &(ancestor_id, percent) in chain[..len].iter().rev() {
                let Some(ancestor) = tree.style(ancestor_id) else {
                    return raw;
                };
                let border = ancestor.border_width.max(0.0) * 2.0;
                let padding = inset(ancestor.padding.top) + inset(ancestor.padding.bottom);
                let inner = (resolved - border - padding).max(0.0);
                resolved = inner * (percent / 100.0);
            }
            Some(AxisSizing::Length(Length::Px(resolved)))
        };
        let bundle = self.bundle;
        let root = self.id;
        std::iter::successors(Some(part.id), |&id| {
            (id != root).then(|| bundle.tree().parent(id)).flatten()
        })
        .find_map(|id| {
            let style = bundle.tree().style(id)?;
            (style.overflow_y == fret_core::layout::Overflow::Scroll)
                .then(|| (bundle.previous(id), resolve_percent(bundle.tree(), id)))
        })
    }

    pub fn has_output(&self, name: &str) -> bool {
        self.bundle.mount().has_controller_output(self.id, name)
    }

    pub fn write_binding(&self, name: &str) -> Option<fret_core::WriteBinding> {
        self.bundle.mount().node_write_binding(self.id, name)
    }

    pub fn read_binding(&self, name: &str) -> Option<PathId> {
        self.bundle.mount().public_binding_path(self.id, name)
    }

    pub fn property_is_bound(&self, name: &str) -> bool {
        self.bundle.mount().property_is_bound(self.id, name)
    }

    pub fn has_active_property(&self, name: &str) -> bool {
        self.bundle.mount().has_active_property(self.id, name)
    }

    pub fn has_authored_event(&self, name: &str) -> bool {
        self.bundle.mount().has_authored_event(self.id, name)
    }

    pub fn evaluated_properties(&self, store: &mut DataStore) -> SmallVec<[(&str, UiValue); 16]> {
        self.bundle.evaluated_properties(store, self.id)
    }

    pub fn property(&self, store: &mut DataStore, name: &str) -> Option<UiValue> {
        self.bundle.property(store, self.id, name)
    }
}

#[doc(hidden)]
pub struct ControllerProjections<'a> {
    bundle: BundleCandidate<'a>,
    id: NodeId,
    pub(super) bundle_overrides: &'a mut FxHashMap<u64, bool>,
    pub(super) bundle_outputs: &'a mut SmallVec<[(NodeId, SmolStr, UiValue); 4]>,
}

impl std::fmt::Debug for ControllerProjections<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControllerProjections")
            .field("node", &self.id)
            .finish_non_exhaustive()
    }
}

impl ControllerProjections<'_> {
    pub fn value(&mut self, name: &str, value: UiValue) {
        if self.bundle.mount().has_controller_output(self.id, name) {
            self.bundle_outputs.push((self.id, name.into(), value));
        }
    }

    pub fn children_mounted(&mut self, mounted: bool) {
        self.set_children_mounted(self.bundle, self.id, mounted, false);
    }

    /// Releases a previous owner's override unless the current owner staged a decision.
    pub fn children_mounted_if_unset(&mut self, mounted: bool) {
        self.set_children_mounted(self.bundle, self.id, mounted, true);
    }

    pub fn children_mounted_for(&mut self, candidate: &ControllerCandidate<'_>, mounted: bool) {
        self.set_children_mounted(candidate.bundle, candidate.id, mounted, false);
    }

    fn set_children_mounted(
        &mut self,
        bundle: BundleCandidate<'_>,
        id: NodeId,
        mounted: bool,
        if_unset: bool,
    ) {
        let Some(identity) = bundle.identity(id) else {
            return;
        };
        let entry = self.bundle_overrides.entry(identity);
        if if_unset {
            entry.or_insert(!mounted);
        } else {
            entry.insert_entry(!mounted);
        }
    }
}

impl crate::runtime::mount::PreparedReload {
    pub(crate) fn prepare_controllers(
        &self,
        current: &crate::runtime::MountedBundle,
        program: Option<&CompiledModule>,
        store: &mut DataStore,
        previous_outputs: &crate::runtime::mount::ControllerOutputs,
        mut prepare: impl FnMut(&mut DataStore, ControllerCandidate<'_>, &mut ControllerProjections<'_>),
    ) -> (
        Option<FxHashSet<u64>>,
        Option<crate::runtime::mount::ControllerOutputs>,
    ) {
        let Some(view) = self.controller_view(current) else {
            return (None, None);
        };
        let mut overrides = FxHashMap::default();
        let mut outputs = SmallVec::new();
        let mut pending: SmallVec<[_; 16]> = ControllerCandidate::bundle_roots(view, program)
            .rev()
            .collect();
        while let Some(candidate) = pending.pop() {
            pending.extend(candidate.children().rev());
            let (bundle, id) = (candidate.bundle, candidate.id);
            prepare(
                store,
                candidate,
                &mut ControllerProjections {
                    bundle,
                    id,
                    bundle_overrides: &mut overrides,
                    bundle_outputs: &mut outputs,
                },
            );
        }
        let mut samples = crate::runtime::mount::ControllerOutputs::default();
        for (node, name, value) in outputs {
            view.mount()
                .stage_controller_output(&mut samples, store, node, name, &value);
        }
        let changed = view.mount().controller_outputs_changed(&samples)
            || previous_outputs
                .keys()
                .any(|key| !samples.contains_key(key));
        (self.next_dormancy(overrides), changed.then_some(samples))
    }
}
