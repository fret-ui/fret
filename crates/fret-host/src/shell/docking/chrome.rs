//! Tab and header decoration, title caches, and hover feedback re-exported from `fret-dockspace`.

#[cfg(test)]
pub(in crate::session) use fret_dockspace::chrome::DockVisuals;
pub use fret_dockspace::chrome::{DockHeaderActionVisual, DockTabDecoration};
pub(in crate::session) use fret_dockspace::chrome::{DockTitles, HeaderVisuals, strip_config};
