//! Dock construction, cached solves and presentation commits.

use super::*;
use fret_dockspace::dockspace_host::prelude::{
    CloseConflictPolicy, ExplicitMainRootClosePolicy, PopOutCloseBehavior,
};

impl DockContainer {
    pub(super) fn new(
        mut dock: Dockspace,
        keys: Option<ItemKeyMap>,
        bindings: HashMap<ItemId, SurfaceId>,
    ) -> Result<Self, HostError> {
        if dock.primary_surface() != DOCK_SURFACE {
            return Err(HostError::Dock);
        }
        let items: HashMap<_, _> = bindings
            .iter()
            .map(|(&item, &surface)| (surface, item))
            .collect();
        if items.len() != bindings.len()
            || (keys.is_some()
                && dock
                    .all_items_iter()
                    .any(|item| !bindings.contains_key(&item)))
        {
            return Err(HostError::Dock);
        }
        // Keep every pane reachable during a temporary space deficit. The
        // solver preserves the authored weights when space becomes available.
        dock.config_mut().overflow_policy = dockspace::PaneOverflowPolicy::Compress;
        Ok(Self {
            dock,
            solve_cache: DockSolveCache::default(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            admission: dockspace::SolveBuffers::default(),
            slots: ChromeBindings::default(),
            pending_slots: ChromeBindings::default(),
            reported_overlay: None,
            chrome: DockChromeState::new().with_strip_config(strip_config(1.)),
            input: DockInputController::new(),
            middle_input: DockInputController::new(),
            keys,
            bindings,
            items,
            presented: None,
            pane_presentations: HashMap::new(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            presentation_epoch: 0,
            list: DrawList::new(),
            #[cfg(feature = "backend-cpu")]
            cpu_damage: Default::default(),
            titles: DockTitles::default(),
            metrics: DockMetrics::default(),
            swallowed_release: HashSet::new(),
            resize_keys: HashSet::new(),
            saved_focus: None,
            hovered: HashMap::new(),
            captures: HashMap::new(),
            dock_presses: HashSet::new(),
            middle_press: None,
            physical_presses: HashMap::new(),
            file_target: None,
            scroll: Default::default(),
            gestures: Default::default(),
            pending_focus: None,
            pending_reveal: None,
            popup_highlight: None,
            reveal_popup_highlight: false,
            theme: None,
            close: CloseCoordinator::new(
                PopOutCloseBehavior::CloseWithMain,
                CloseConflictPolicy::BlockAll,
                ExplicitMainRootClosePolicy::Allow,
            ),
            pending_closes: Vec::new(),
            input_clock: std::time::Instant::now(),
            a11y: DockAccessibility::default(),
            closing: HashSet::new(),
            native: native_dock::NativeDock::default(),
            #[cfg(feature = "backend-wgpu")]
            slot_placements: Vec::new(),
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            staged_panes: Default::default(),
        })
    }

    #[cfg(feature = "backend-cpu")]
    pub(in crate::session) fn capture_copy(&self) -> Result<Self, HostError> {
        // A solve mutates tab scroll, popup state, configuration and reveal requests.
        // Keep those changes and temporary title nodes out of the native session.
        let mut copy = Self::new(self.dock.clone(), self.keys.clone(), self.bindings.clone())?;
        *copy.dock.config_mut() = self.dock.config().clone();
        copy.pending_slots = self.pending_slots;
        copy.chrome = self.chrome.clone();
        copy.titles.metrics = self.titles.metrics;
        copy.titles.active_item = self.titles.active_item;
        copy.titles.hover = self.titles.hover;
        copy.titles.splitter_hover = self.titles.splitter_hover;
        copy.titles.tooltip_visible = self.titles.tooltip_visible;
        copy.titles.visuals = Arc::clone(&self.titles.visuals);
        copy.metrics = self.metrics;
        copy.theme = self.theme;
        copy.pending_reveal = self.pending_reveal;
        copy.popup_highlight = self.popup_highlight;
        copy.reveal_popup_highlight = self.reveal_popup_highlight;
        Ok(copy)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn prepare(
        &mut self,
        app: &impl HostApp,
        text: &mut TextLayoutCache,
        size: [f32; 2],
        scale: f32,
    ) -> Result<SolvedWindow, HostError> {
        let palette = app.dock_chrome_theme().or(self.theme).unwrap_or_default();
        self.prepare_with_theme(app, text, size, scale, palette)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn prepare_with_theme(
        &mut self,
        app: &impl HostApp,
        text: &mut TextLayoutCache,
        size: [f32; 2],
        scale: f32,
        palette: DockChromeTheme,
    ) -> Result<SolvedWindow, HostError> {
        let (bounds, bars) = self.pending_slots.layout(size)?;
        let overlay = self.pending_slots.overlay_placement(size);
        let environment = app.dock_metrics().unwrap_or(self.metrics);
        let factor = f64::from(environment.factor());
        if !factor.is_finite() || !environment.header_height.is_finite() {
            return Err(HostError::Dock);
        }
        if self.titles.metrics != environment {
            self.solve_cache.solved = None;
            self.titles.clear(text);
            self.titles.metrics = environment;
            self.chrome.reset_interaction();
            self.chrome.strip_config = strip_config(factor);
            self.dock.config_mut().tabs_chrome.header_height =
                environment.header_height.max(20.) * factor;
            self.popup_highlight = None;
            self.reveal_popup_highlight = false;
        }
        if self.titles.update_typography(palette) {
            self.solve_cache.solved = None;
        }
        self.titles.splitter_dragging = match self.dock.active_resize_target() {
            Some(dockspace::ActiveResizeTarget::Splitter(id)) => Some(id),
            _ => None,
        };
        if self.dock.has_active_gesture() || self.chrome.has_open_popup() {
            self.titles.dismiss_tooltip();
        }
        self.titles.popup_id = self.chrome.popup_id();
        self.titles.popup = self.chrome.open_popup_node();
        self.titles.highlight = self.popup_highlight;
        let fallback = dock_metrics().pane_sizing;
        if self.solve_cache.version != Some(self.dock.version()) {
            self.solve_cache = DockSolveCache {
                items: self.dock.all_items(),
                version: Some(self.dock.version()),
                metrics: fret_dockspace::PaneMetrics::new(fallback),
                solved: None,
            };
        }
        for &item in &self.solve_cache.items {
            let sizing = if self.is_primary_item(item) {
                let surface = self.surface(item);
                let title = app.pane_title(surface).unwrap_or("Pane");
                if !self.titles.has_title(item, title) {
                    self.solve_cache.solved = None;
                    self.titles.set_title(item, title);
                }
                app.pane_sizing(surface).unwrap_or(fallback)
            } else {
                fallback
            };
            let tab = self.titles.visuals.tabs.get(&item);
            let height = self.dock.config().tabs_chrome.header_height;
            let icon = if tab.and_then(|v| v.icon()).is_some() {
                f64::from(palette.resolved_tab_icon_size()).min(height)
            } else {
                0.
            };
            let dot = if tab.is_some_and(DockTabDecoration::is_dirty) {
                f64::from(finite_extent(palette.dirty_indicator_size).min(24.)).min(height)
            } else {
                0.
            };
            if self.titles.set_tab_slots(item, icon, dot) {
                self.solve_cache.solved = None;
            }
            self.solve_cache.metrics.set(item, sizing);
        }
        let metrics = self.solve_cache.metrics.clone();
        let idle = !self.dock.has_active_gesture();
        if idle
            && self.pending_reveal.is_none()
            && !self.reveal_popup_highlight
            && let Some(cache) = &self.solve_cache.solved
            && cache.frame.matches(&self.dock)
            && cache.frame.layout().bounds == bounds
            && cache.frame.layout().direction == environment.direction
            && cache.frame.pane_metrics() == &metrics
            && cache.scale == scale
            && cache.chrome == self.chrome
            && &cache.policy == self.dock.policy()
        {
            return Ok(SolvedWindow {
                dock: cache.frame.clone(),
                bars,
                overlay,
                slots: self.pending_slots,
            });
        }
        self.solve_cache.solved = None;
        let mut measurer = TabLabelMeasurer::new(
            text,
            &mut self.titles.nodes,
            environment.tab_style(&self.titles.tab_style),
            scale,
        );
        let mut solved = self.chrome.solve_panes(
            &self.dock,
            DOCK_SURFACE,
            bounds,
            environment.direction,
            metrics,
            &mut measurer,
        )?;
        let mut revealed = false;
        if let Some(item) = self.pending_reveal.take() {
            let key = TabKey::Item(item);
            revealed = solved
                .layout()
                .all_tabs()
                .find(|tabs| tabs.members.iter().any(|member| member.key == key))
                .and_then(|tabs| {
                    let strip = solved.strip(tabs.node)?;
                    Some(self.chrome.ensure_tab_visible(tabs.node, key, strip))
                })
                .unwrap_or(false);
        }
        if std::mem::take(&mut self.reveal_popup_highlight)
            && let Some(popup) = solved.popup()
            && let Some(key) = self.popup_highlight
        {
            let delta = popup.menu().ensure_row_visible(key) - popup.menu().scroll_offset;
            revealed |= self.chrome.scroll_popup(delta, popup.menu());
        }
        if revealed {
            solved = self.chrome.solve_panes(
                &self.dock,
                DOCK_SURFACE,
                bounds,
                environment.direction,
                solved.pane_metrics().clone(),
                &mut measurer,
            )?;
        }
        if idle {
            self.solve_cache.solved = Some(CachedSurface {
                frame: solved.clone(),
                chrome: self.chrome.clone(),
                policy: self.dock.policy().clone(),
                scale,
            });
        }
        Ok(SolvedWindow {
            dock: solved,
            bars,
            overlay,
            slots: self.pending_slots,
        })
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn chrome_theme(
        &self,
        app: &impl HostApp,
        environment: &crate::session::HostEnvironment,
    ) -> DockChromeTheme {
        if !environment.high_contrast
            && let Some(theme) = app.dock_chrome_theme().or(self.theme)
        {
            return theme;
        }
        dock_chrome_theme_from_environment(environment.theme, environment.high_contrast)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn admit_presentation(
        &mut self,
        surface: &SolvedWindow,
    ) -> Result<[Option<SurfaceId>; 3], HostError> {
        // Dock gestures use the bounds of the frame the user can interact with.
        let layout = surface.layout();
        // An idle cache hit shares the exact layout already admitted. Re-solving
        // it would allocate a second tree just to record the same viewport.
        if self.dock.has_active_gesture()
            || self
                .presented
                .as_ref()
                .is_none_or(|old| !std::ptr::eq(old.surface.layout(), layout))
        {
            self.dock.solve_frame_into(
                layout.surface,
                layout.bounds,
                layout.direction,
                surface.pane_metrics(),
                &mut self.admission,
            )?;
        }
        Ok(self.presented.as_ref().map_or([None; 3], |old| {
            let [top, bottom] = old.surface.bars;
            [top, bottom, old.surface.overlay].map(|pane| {
                let id = self.slots.surface(pane?.item())?;
                let visible = surface
                    .slots
                    .item(id)
                    .and_then(|item| surface.placement(item));
                visible.is_none().then_some(id)
            })
        }))
    }

    #[cfg(test)]
    pub(in crate::session) fn present_for_test(
        &mut self,
        surface: SolvedWindow,
        mapping: SurfaceMapping,
    ) -> Result<(), HostError> {
        self.admit_presentation(&surface)?;
        self.commit_presentation(surface, mapping);
        Ok(())
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) fn commit_presentation(
        &mut self,
        surface: SolvedWindow,
        mapping: SurfaceMapping,
    ) {
        self.slots = surface.slots;
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        let epoch = self.presentation_epoch;
        let scale_changed = self
            .presented
            .as_ref()
            .is_some_and(|frame| frame.mapping.scale() != mapping.scale());
        for &placement in surface.all_panes() {
            let pane =
                self.pane_presentations
                    .entry(placement.item())
                    .or_insert(PanePresentation {
                        placement,
                        generation: epoch,
                        last_seen: epoch,
                    });
            if scale_changed || pane.placement != placement {
                pane.placement = placement;
                pane.generation = epoch;
            }
            pane.last_seen = epoch;
        }
        self.pane_presentations
            .retain(|_, pane| pane.last_seen == epoch);
        self.a11y.retain_chrome_nodes(&surface);
        self.commit_visuals();
        self.presented = Some(DockPresentation { surface, mapping });
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn commit_visuals(&mut self) {
        // Only publish changes after presentation. Never share the mutable tab map
        // with AccessKit, since a single dirty edit would detach the entire workspace.
        if !self.titles.visuals.changed_tabs.is_empty() {
            let visuals = Arc::make_mut(&mut self.titles.visuals);
            for item in visuals.changed_tabs.drain() {
                if visuals
                    .tabs
                    .get(&item)
                    .is_some_and(DockTabDecoration::is_dirty)
                {
                    self.a11y.dirty_tabs.insert(item);
                } else {
                    self.a11y.dirty_tabs.remove(&item);
                }
            }
        }
        self.a11y.actions = Arc::clone(&self.titles.visuals.actions);
    }

    pub(in crate::session) fn pane_presentation(&self, pane: PanePlacement) -> Option<u64> {
        Some(self.pane_presentations.get(&pane.item())?.generation)
    }
}
