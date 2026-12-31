use std::ops::Range;

#[cfg(target_os = "windows")]
mod imm32;
#[cfg(target_os = "windows")]
mod window;

#[cfg(target_os = "windows")]
pub use window::WindowsIme;

/// Surface, occupant, session and document publication at callback entry.
pub type Stamp = [u64; 4];
/// A relative UTF-16 range paired with its composition style.
pub type Clause = (Range<usize>, PreeditClauseStyle);
/// Visual state assigned to a run of preedit text by IMM32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditClauseStyle {
    /// Unconverted input.
    Raw,
    /// Converted text outside the active target.
    Converted,
    /// The current conversion target.
    TargetSelected,
    /// Input marked invalid by the IME.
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
    /// Left edge in pixels.
    pub left: i32,
    /// Top edge in pixels.
    pub top: i32,
    /// Right edge in pixels.
    pub right: i32,
    /// Bottom edge in pixels.
    pub bottom: i32,
}

/// Input buffered by the Windows adapter for the owning host window.
#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub enum Win32ImeEvent {
    /// Composition has started.
    Enabled,
    /// New marked text and its formatting.
    Preedit {
        /// Scalar-aligned runs relative to the marked string.
        clauses: Vec<Clause>,
        /// Current composition string.
        text: String,
        /// Directed anchor and caret relative to the preedit, in UTF-16 units.
        selection_utf16: Option<[usize; 2]>,
    },
    /// Final text to insert.
    Commit(String),
    /// Discard uncommitted marked text.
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
