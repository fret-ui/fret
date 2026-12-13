#![cfg(feature = "registry-goldens")]

#[path = "dynamic_state_goldens/app_controls.rs"]
mod app_controls;
#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "dynamic_state_goldens/environment.rs"]
mod environment;
#[path = "dynamic_state_goldens/fixtures.rs"]
mod fixtures;
#[path = "dynamic_state_goldens/hud.rs"]
mod hud;
#[path = "fixtures/inspector_color.rs"]
mod inspector_color;
#[path = "fixtures/packages.rs"]
pub mod package_fixtures;
#[path = "dynamic_state_goldens/studio.rs"]
mod studio;
