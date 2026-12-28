#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod accessibility;
#[cfg(not(target_arch = "wasm32"))]
mod app_builder;
#[cfg(not(target_arch = "wasm32"))]
mod blueprint_cache;
#[cfg(not(target_arch = "wasm32"))]
mod bundle_session;
#[cfg(all(not(target_arch = "wasm32"), feature = "devtools"))]
mod canvas;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
mod client_titlebar;
#[cfg(not(target_arch = "wasm32"))]
mod clipboard;
mod common;
#[cfg(not(target_arch = "wasm32"))]
mod cross_component_stress;
#[cfg(not(target_arch = "wasm32"))]
mod dock;
#[cfg(not(target_arch = "wasm32"))]
mod dock_chrome_theme;
#[cfg(not(target_arch = "wasm32"))]
mod dsl_format;
#[cfg(all(feature = "external-driver", not(target_arch = "wasm32")))]
mod external_driver;
#[cfg(not(target_arch = "wasm32"))]
mod host_input_oracle;
#[cfg(not(target_arch = "wasm32"))]
mod hot_reload;
#[cfg(not(target_arch = "wasm32"))]
mod ime_chaos_replay;
#[cfg(not(target_arch = "wasm32"))]
mod input_layout;
#[cfg(not(target_arch = "wasm32"))]
mod keyboard;
#[cfg(not(target_arch = "wasm32"))]
mod measurement;
#[cfg(not(target_arch = "wasm32"))]
mod menu_popup_bridge;
#[cfg(not(target_arch = "wasm32"))]
mod mount_feedback;
#[cfg(not(target_arch = "wasm32"))]
mod native_gamepad;
#[cfg(not(target_arch = "wasm32"))]
mod native_input;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../examples/support/package.rs"]
mod package;
#[cfg(not(target_arch = "wasm32"))]
mod password_privacy;
#[cfg(not(target_arch = "wasm32"))]
mod plan39_examples;
mod platform_services;
#[cfg(not(target_arch = "wasm32"))]
mod profiler;
#[cfg(not(target_arch = "wasm32"))]
mod publication;
mod remote_selection;
mod send_sync;
mod serialization;
#[cfg(not(target_arch = "wasm32"))]
mod single_turn_redraw;
#[cfg(not(target_arch = "wasm32"))]
mod taffy_017_visual;
#[cfg(not(target_arch = "wasm32"))]
mod transfer_drags;
#[cfg(not(target_arch = "wasm32"))]
mod w1b_host_scrub;
mod wave5c_mobile_web;
#[cfg(not(target_arch = "wasm32"))]
mod window_overlay_portal;
