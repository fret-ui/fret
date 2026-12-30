use std::ops::Range;

#[cfg(target_os = "windows")]
mod imm32;
#[cfg(target_os = "windows")]
mod window;

#[cfg(target_os = "windows")]
pub use window::WindowsIme;

/// Surface, occupant, session and document publication at callback entry.
pub type Stamp = [u64; 4];
pub type Clause = (Range<usize>, PreeditClauseStyle);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditClauseStyle {
    Raw,
    Converted,
    TargetSelected,
    Error,
}

/// Convert IMM32's per-code-unit attributes to scalar-aligned relative runs.
pub fn attribute_clauses(text: &str, attributes: &[u8]) -> Vec<Clause> {
    let mut result: Vec<Clause> = Vec::new();
    let mut pos = 0;
    for ch in text.chars() {
        let style = match attributes.get(pos) {
            Some(1 | 3) => PreeditClauseStyle::TargetSelected,
            Some(2 | 5) => PreeditClauseStyle::Converted,
            Some(4) => PreeditClauseStyle::Error,
            _ => PreeditClauseStyle::Raw,
        };
        let end = pos + ch.len_utf16();
        if let Some((range, prev)) = result.last_mut()
            && *prev == style
        {
            range.end = end;
        } else {
            result.push((pos..end, style));
        }
        pos = end;
    }
    result
}

/// A rectangle in physical pixels relative to the HWND's client origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Input buffered by the Windows adapter for the owning host window.
#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub enum Win32ImeEvent {
    Enabled,
    Preedit {
        clauses: Vec<Clause>,
        text: String,
        /// Directed anchor and caret relative to the preedit, in UTF-16 units.
        selection_utf16: Option<[usize; 2]>,
    },
    Commit(String),
    Cancel,
}

impl std::fmt::Debug for Win32ImeEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Enabled => "Enabled",
            Self::Preedit { .. } => "Preedit",
            Self::Commit(_) => "Commit",
            Self::Cancel => "Cancel",
        })
    }
}

#[test]
fn imm_attributes_preserve_surrogate_boundaries() {
    use PreeditClauseStyle::*;
    let text = "a😀xy";
    let clauses = attribute_clauses(text, &[0, 2, 1, 3, 4]);
    assert_eq!(
        clauses,
        vec![
            (0..1, Raw),
            (1..3, Converted),
            (3..4, TargetSelected),
            (4..5, Error)
        ]
    );
}
