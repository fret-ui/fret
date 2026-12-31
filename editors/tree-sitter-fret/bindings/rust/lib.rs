//! Fret language and queries for Tree-sitter hosts.

#![warn(missing_docs)]

use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_fret() -> *const ();
}

/// Generated language descriptor for `@fret(1)`.
// # SAFETY
// build.rs links the generated C function of this name and ABI. It
// takes no arguments and returns the address of a static TSLanguage.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_fret) };

/// Syntax highlighting captures.
pub const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/highlights.scm");
/// Foldable syntax regions.
pub const FOLDS_QUERY: &str = include_str!("../../queries/folds.scm");
/// Paired delimiters.
pub const BRACKETS_QUERY: &str = include_str!("../../queries/brackets.scm");
/// Indentation rules.
pub const INDENTS_QUERY: &str = include_str!("../../queries/indents.scm");
/// Lexical scopes, definitions and references.
pub const LOCALS_QUERY: &str = include_str!("../../queries/locals.scm");
/// Outline symbols.
pub const OUTLINE_QUERY: &str = include_str!("../../queries/outline.scm");
/// Generated node schema in JSON format.
pub const NODE_TYPES: &str = include_str!("../../src/node-types.json");
