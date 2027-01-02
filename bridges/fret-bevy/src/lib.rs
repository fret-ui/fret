//! Fret rendering, asset updates and reflected fields for a Bevy host sharing one wgpu device.

mod assets;
mod reflect;
mod render;

pub use assets::{BevyAssetProvider, BevyAssetUpdate};
pub use reflect::{ExternalReflectAdapter, ReflectAdapter, ReflectSchemaHandle};
pub use render::{BevySurfacePreferences, BevyViewTarget, BevyViewport, FretBevyBridge};
