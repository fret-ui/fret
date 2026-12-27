#![forbid(unsafe_code)]

mod support;

use fret_tooling::{
    DocumentIndex, Severity,
    catalog::{TagScope, standard_descriptor_catalog},
    source_diagnostics,
};
use serde_json::{Value, json};
use std::fs;
use support::workspace::{APP_MANIFEST, TILE_MANIFEST, app_with_tile, package, temp_workspace};
use support::{Session, at, position, uri};

// Include each group here to preserve the existing libtest names.
include!("protocol/bindings.rs");
include!("protocol/navigation.rs");
include!("protocol/completion.rs");
include!("protocol/diagnostics.rs");
include!("protocol/code_actions.rs");
include!("protocol/document_sync.rs");
include!("protocol/workspace_imports.rs");
include!("protocol/workspace_lifecycle.rs");
include!("protocol/builtin_sources.rs");
include!("protocol/editor_features.rs");
include!("protocol/actions.rs");
include!("protocol/adr0029.rs");
