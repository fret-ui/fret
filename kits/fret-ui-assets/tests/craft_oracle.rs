//! Component craft tests run independently of the registry and GPU golden suites.

#[path = "fixtures/app_shell.rs"]
mod app_shell;
#[path = "fixtures/code_editor.rs"]
mod code_editor;
#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "craft_oracle/mod.rs"]
mod craft_oracle_sweep;
#[path = "fixtures/packages.rs"]
pub mod package_fixtures;

#[path = "fixtures/enterprise_dashboard.rs"]
mod enterprise_dashboard;
