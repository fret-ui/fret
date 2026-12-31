//! The canonical `@fret(1)` formatter and its tooling edit projection.

pub use fret_compiler::{FormatError, FormatOptions, format_source, format_source_with_options};

use crate::TextEdit;

/// Computes canonical formatting edits using the default options.
pub fn format_edits(source: &str) -> Result<Vec<TextEdit>, FormatError> {
    format_edits_with_options(source, FormatOptions::default())
}

/// Projects compiler formatting changes into UTF-8 byte edits for the supplied options.
pub fn format_edits_with_options(
    source: &str,
    options: FormatOptions,
) -> Result<Vec<TextEdit>, FormatError> {
    fret_compiler::format_edits_with_options(source, options).map(|edits| {
        edits
            .into_iter()
            .map(|edit| TextEdit {
                start: edit.start() as usize,
                end: edit.end() as usize,
                replacement: edit.into_replacement(),
            })
            .collect()
    })
}
