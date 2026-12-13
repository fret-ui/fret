//! Native frame tests included by the host redraw module.

#[path = "native_frame/accessibility.rs"]
mod accessibility;
#[cfg(feature = "devtools")]
#[path = "native_frame/devtools.rs"]
mod devtools;
#[path = "native_frame/dock_routing.rs"]
mod dock_routing;
#[path = "native_frame/helpers.rs"]
mod helpers;
#[path = "native_frame/input_layout.rs"]
mod input_layout;
#[cfg(feature = "backend-cpu")]
#[path = "native_frame/live/mod.rs"]
mod live;
#[path = "native_frame/modal.rs"]
mod modal;
#[path = "native_frame/redraw.rs"]
mod redraw;
