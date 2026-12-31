//! Tab and header decoration, title caches and hover feedback.

use super::*;
use fret_dockspace::TabTextNodes;

/// Presentation metadata independent of a pane's title and close affordance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockTabDecoration {
    icon: Option<fret_render::Icon>,
    pub(super) dirty: bool,
}

impl DockTabDecoration {
    /// Sets or removes the leading monochrome icon.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Shows or hides the unsaved-change dot.
    #[must_use]
    pub fn with_dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Returns the leading icon, if configured.
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Whether the pane has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

/// Icon and accessible name shared by header slots with the same action ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockHeaderActionVisual {
    icon: Option<fret_render::Icon>,
    label: String,
    tooltip: Option<String>,
}

impl DockHeaderActionVisual {
    /// Sets a monochrome icon or restores the built-in glyph.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Sets the accessible button name. Empty labels use the built-in name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Provides a description for the header button.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Returns the optional header button description.
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    /// Returns the custom icon, if configured.
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Returns the custom accessible name.
    pub fn label(&self) -> &str {
        &self.label
    }
}

pub(super) fn strip_config(factor: f64) -> fret_dockspace::dockspace_chrome::TabStripConfig {
    use fret_dockspace::dockspace_chrome::{TabStripConfig, TabStripConfigPatch};
    let base = TabStripConfig::default();
    base.with_patch(&TabStripConfigPatch {
        min_tab_width: Some(base.min_tab_width * factor),
        max_tab_width: Some(base.max_tab_width * factor),
        close_button_extent: Some(base.close_button_extent * factor),
        overflow_button_extent: Some(base.overflow_button_extent * factor),
        leading_slot_spacing: Some(5. * factor),
        status_slot_spacing: Some(6. * factor),
        ..Default::default()
    })
}

#[derive(Clone, Default)]
pub(super) struct HeaderVisuals {
    pub(super) global: HashMap<HeaderActionId, DockHeaderActionVisual>,
    pub(super) groups: HashMap<(dockspace::NodeId, HeaderActionId), DockHeaderActionVisual>,
}

impl HeaderVisuals {
    pub(super) fn get(
        &self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) -> Option<&DockHeaderActionVisual> {
        self.groups
            .get(&(node, action))
            .or_else(|| self.global.get(&action))
    }
}

impl DockVisuals {
    pub(in crate::session) fn action(
        &self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) -> Option<&DockHeaderActionVisual> {
        self.actions.get(node, action)
    }

    pub(super) fn set_tab(&mut self, item: ItemId, decoration: DockTabDecoration) {
        self.changed_tabs.insert(item);
        if decoration == DockTabDecoration::default() {
            self.tabs.remove(&item);
        } else {
            self.tabs.insert(item, decoration);
        }
    }
}

type ChromeHit = (
    dockspace::NodeId,
    fret_dockspace::dockspace_chrome::TabStripHit,
);
pub(in crate::session) struct DockTitles {
    pub(in crate::session) nodes: TabTextNodes,
    pub(in crate::session) visuals: Arc<DockVisuals>,
    #[allow(dead_code)]
    pub(in crate::session) card_bounds: HashMap<ItemId, LogicalRect>,
    pub(in crate::session) metrics: DockMetrics,
    pub(in crate::session) popup_id: Option<u64>,
    pub(in crate::session) popup_hover: Option<(u64, TabKey)>,
    pub(in crate::session) popup_pressed: Option<(u64, TabKey)>,
    pub(in crate::session) hover: Option<ChromeHit>,
    pub(in crate::session) pressed: Option<ChromeHit>,
    pub(in crate::session) focus: Option<ChromeHit>,
    pub(in crate::session) splitter_focus: Option<dockspace::SplitterId>,
    pub(in crate::session) splitter_hover: Option<dockspace::SplitterId>,
    #[allow(dead_code)]
    pub(in crate::session) splitter_dragging: Option<dockspace::SplitterId>,
    #[allow(dead_code)]
    pub(in crate::session) active_item: Option<ItemId>,
    pub(in crate::session) tooltip_deadline: Option<std::time::Duration>,
    pub(in crate::session) tooltip_visible: bool,
    #[allow(dead_code)]
    pub(in crate::session) tab_style: fret_core::text::TextStyle,
    pub(in crate::session) popup: Option<dockspace::NodeId>,
    pub(in crate::session) highlight: Option<TabKey>,
}
impl Default for DockTitles {
    fn default() -> Self {
        // Native composition temporarily takes the title cache every frame.
        static EMPTY: std::sync::LazyLock<Arc<DockVisuals>> =
            std::sync::LazyLock::new(Arc::default);
        Self {
            nodes: TabTextNodes::default(),
            visuals: Arc::clone(&EMPTY),
            card_bounds: HashMap::new(),
            metrics: DockMetrics::default(),
            popup_id: None,
            popup_hover: None,
            popup_pressed: None,
            hover: None,
            pressed: None,
            focus: None,
            splitter_focus: None,
            splitter_hover: None,
            splitter_dragging: None,
            active_item: None,
            tooltip_deadline: None,
            tooltip_visible: false,
            tab_style: fret_core::text::TextStyle::default()
                .with(|s| s.font_size = fret_core::layout::Length::Px(13.)),
            popup: None,
            highlight: None,
        }
    }
}

impl DockTitles {
    #[allow(dead_code)]
    pub(super) fn update_typography(&mut self, palette: DockChromeTheme) -> bool {
        let family = palette
            .tab_font_family
            .filter(|f| !f.is_empty())
            .unwrap_or("sans-serif");
        let size = palette
            .tab_font_size
            .filter(|size| size.is_finite())
            .unwrap_or(13.)
            .clamp(6., 96.);
        let weight = fret_core::text::FontWeight::new(f32::from(
            palette.tab_font_weight.unwrap_or(400).clamp(1, 1000),
        ));
        let style = &mut self.tab_style;
        let size = fret_core::layout::Length::Px(size * self.metrics.factor());
        if style.font_size == size && style.font_weight == weight && style.font_family == family {
            return false;
        }
        style.font_size = size;
        style.font_weight = weight;
        style.font_family = family.into();
        true
    }

    pub(in crate::session) fn dismiss_tooltip(&mut self) -> bool {
        self.tooltip_deadline = None;
        std::mem::take(&mut self.tooltip_visible)
    }

    pub(in crate::session) fn update_popup_close(
        &mut self,
        hover: Option<(u64, TabKey)>,
        pressed: Option<bool>,
    ) -> bool {
        let changed = self.popup_hover != hover;
        self.popup_hover = hover;
        if let Some(down) = pressed {
            self.popup_pressed = if down { hover } else { None };
        }
        changed || pressed.is_some()
    }

    pub(in crate::session) fn cancel_buttons(&mut self) {
        self.popup_pressed = None;
        self.pressed = None;
    }

    pub(in crate::session) fn clear_hover(&mut self) -> bool {
        let popup = self.popup_hover.take().is_some();
        let changed = self.hover.take().is_some() || popup;
        let splitter = self.splitter_hover.take().is_some();
        self.dismiss_tooltip() || changed || splitter
    }

    pub(in crate::session) fn update_hover(
        &mut self,
        hover: Option<ChromeHit>,
        splitter: Option<dockspace::SplitterId>,
        now: std::time::Duration,
        can_show: bool,
    ) -> bool {
        let changed = self.hover != hover;
        let repaint = changed || self.splitter_hover != splitter;
        self.splitter_hover = splitter;
        self.hover = hover;
        if changed || !can_show {
            let hidden = self.dismiss_tooltip();
            if can_show
                && let Some((node, fret_dockspace::dockspace_chrome::TabStripHit::Action(id))) =
                    hover
                && self
                    .visuals
                    .action(node, id)
                    .and_then(|v| v.tooltip())
                    .is_some_and(|s| !s.is_empty())
            {
                self.tooltip_deadline = Some(now + std::time::Duration::from_millis(500));
            }
            return repaint || hidden;
        }
        repaint
    }

    pub(in crate::session) fn poll_tooltip(&mut self, now: std::time::Duration) -> bool {
        if self.tooltip_deadline.take_if(|due| *due <= now).is_some() {
            self.tooltip_visible = true;
            return true;
        }
        false
    }
}

impl std::ops::Deref for DockTitles {
    type Target = TabTextNodes;
    fn deref(&self) -> &Self::Target {
        &self.nodes
    }
}
impl std::ops::DerefMut for DockTitles {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.nodes
    }
}
