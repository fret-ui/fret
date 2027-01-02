//! Node-keyed mount projections and their retirement rules.

use std::sync::Arc;

use fret_core::{OccupantId, PseudoState};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::patch::configuration::DragConfig;

use super::{
    MountedBundle, NodeId, Retained, UiTree, UiValue, inspection, motion, overlay, portal_binding,
    resources, style, virtual_window,
};

impl Retained {
    pub(super) fn captures_control_properties(&self) -> bool {
        self.host_container && self.host_slot.is_none() || self.part_name.is_some()
    }
}

// The field list drives both bulk and point retirement. The specialized fields
// below own a tree registration, an exit snapshot, or an occupant stamp.
macro_rules! node_tables {
    ($($name:ident: $value:ty),+ $(,)?) => {
        #[derive(Default)]
        pub(super) struct MountNodeTables {
            $(pub(super) $name: FxHashMap<NodeId, $value>,)+
            pub(super) frozen_bindings: FxHashSet<NodeId>,
            pub(super) drag: FxHashMap<NodeId, DragConfig>,
            pub(super) portal_bindings: FxHashMap<NodeId, portal_binding::PortalBinding>,
            pub(super) pseudo_previews: FxHashMap<NodeId, (OccupantId, PseudoState)>,
            pub(super) inspected_node: Option<OccupantId>,
            pub(super) read_scratch: inspection::ReadScratch,
        }

        impl MountNodeTables {
            pub(super) fn remove_node(&mut self, node: NodeId, tree: &mut UiTree, owner: &Arc<()>, keep_portal: bool) -> bool {
                // Writers also mutate these tables directly and swap whole maps on
                // reload. Their lengths stay authoritative across both operations.
                $(if !self.$name.is_empty() {
                    self.$name.remove(&node);
                })+
                if !self.frozen_bindings.is_empty() {
                    self.frozen_bindings.remove(&node);
                }
                let had_portal = !keep_portal
                    && !self.portal_bindings.is_empty()
                    && self.portal_bindings.remove(&node).is_some();
                if !self.pseudo_previews.is_empty() {
                    self.pseudo_previews.remove(&node);
                }
                self.inspected_node = self.inspected_node.filter(|id| id.node() != node);
                if !self.drag.is_empty() && let Some(config) = self.drag.remove(&node) {
                    DragConfig::default().apply(tree, node, &config, Arc::downgrade(owner));
                }
                had_portal
            }

            pub(super) fn clear_for_initial_publish(&mut self) {
                $(self.$name.clear();)+
                self.frozen_bindings.clear();
                self.drag.clear();
                self.portal_bindings.clear();
                self.pseudo_previews.clear();
                self.inspected_node = None;
            }

            #[cfg(all(test, feature = "source"))]
            pub(super) fn entries_for(&self, node: NodeId) -> impl Iterator<Item = &'static str> {
                [
                    $((stringify!($name), self.$name.contains_key(&node)),)+
                    ("frozen_bindings", self.frozen_bindings.contains(&node)),
                    ("drag", self.drag.contains_key(&node)),
                    ("portal_bindings", self.portal_bindings.contains_key(&node)),
                    ("pseudo_previews", self.pseudo_previews.contains_key(&node)),
                    ("inspected_node", self.inspected_node.is_some_and(|id| id.node() == node)),
                ]
                .into_iter()
                .filter_map(|(name, present)| present.then_some(name))
            }
        }
    };
}

node_tables! {
    properties: inspection::Samples,
    control_properties: Vec<inspection::ControlProperty>,
    preview_properties: inspection::Samples,
    computed_styles: style::ComputedStyle,
    modal_barriers: fret_core::behaviors::OpeningId,
    scroll_reveals: overlay::ScrollReveal,
    scroll_bounces: (),
    focus_observations: UiValue,
    published_textures: resources::NodeTextures,
    published_icons: resources::IconSample,
    node_cursors: [u8; 16],
    transition_values: motion::TransitionValues,
    virtual_placements: virtual_window::Placement,
    virtual_scrolls: virtual_window::ScrollGeometry,
}

impl MountNodeTables {
    pub(super) fn publish_scroll_bounce(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        config: Option<fret_core::behaviors::ScrollBounceConfig>,
    ) {
        let default = fret_core::behaviors::ScrollBounceConfig::default();
        match config {
            Some(config) if config != default => {
                self.scroll_bounces.insert(node, ());
                tree.set_scroll_bounce_config(node, config);
            }
            config => {
                let had_config =
                    !self.scroll_bounces.is_empty() && self.scroll_bounces.remove(&node).is_some();
                if had_config || config.is_some() {
                    tree.set_scroll_bounce_config(node, default);
                }
            }
        }
    }

    // The row was already projected against its new parameters. Only discard
    // state belonging to the previous occupant, keeping the new visual values.
    pub(super) fn recycle(&mut self, node: NodeId) {
        if !self.pseudo_previews.is_empty() {
            self.pseudo_previews.remove(&node);
        }
        self.inspected_node = self.inspected_node.filter(|id| id.node() != node);
        if !self.preview_properties.is_empty() {
            self.preview_properties.remove(&node);
        }
        if !self.focus_observations.is_empty() {
            self.focus_observations.remove(&node);
        }
        if !self.frozen_bindings.is_empty() {
            self.frozen_bindings.remove(&node);
        }
        if !self.scroll_reveals.is_empty() {
            self.scroll_reveals.remove(&node);
        }
        if !self.transition_values.is_empty() {
            self.transition_values.remove(&node);
        }
    }

    pub(super) fn inherit_reload(
        &mut self,
        old: &mut Self,
        tree: &UiTree,
        same_image: bool,
        window_only: bool,
        capture_properties: bool,
    ) {
        std::mem::swap(self, old);
        // Geometry was prepared against the candidate window. Focus observations
        // have already been transferred for surviving sessions with the same seat.
        std::mem::swap(&mut self.virtual_placements, &mut old.virtual_placements);
        std::mem::swap(&mut self.virtual_scrolls, &mut old.virtual_scrolls);
        std::mem::swap(&mut self.focus_observations, &mut old.focus_observations);
        std::mem::swap(&mut self.preview_properties, &mut old.preview_properties);
        if !capture_properties {
            // A full projection can recapture the inspected occupant. A window
            // update may leave its bindings untouched.
            let inspected = self
                .inspected_node
                .filter(|id| window_only && id.is_live_in(tree));
            self.properties
                .retain(|&node, _| inspected.is_some_and(|id| id.node() == node));
        }
        if !window_only {
            self.computed_styles.clear();
            self.node_cursors.clear();
        }
        if !same_image {
            self.published_textures.clear();
            self.published_icons.clear();
        }
    }
}

impl MountedBundle {
    pub(super) fn clear_staged_node_tables(&mut self) {
        self.bundle.lifecycle.tables.clear_for_initial_publish();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_properties
            .clear();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_parts
            .clear();
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .reset_sessions
            .clear();
    }
}
