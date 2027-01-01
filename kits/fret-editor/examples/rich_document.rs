//! A headless host with two formatted leaves and a mention chip.
#![forbid(unsafe_code)]

#[path = "rich_document/host.rs"]
mod host;

use fret_editor::mounted_leaf::{EditorAffinity, EditorError, EditorPosition, EditorRange};
use host::{BODY, Host, TITLE};

fn main() -> Result<(), EditorError> {
    let mut host = Host::new();
    host.edit(TITLE, 5..5, "!")?;
    host.edit(BODY, 0..1, "")?;
    let before = host.document.clone();
    let selection = EditorRange::new(
        EditorPosition::new(TITLE, 2, EditorAffinity::Downstream),
        EditorPosition::new(BODY, 2, EditorAffinity::Upstream),
    );
    let layout = host.layout()?;
    let mut rects = Vec::new();
    layout.selection_rects(&selection, &mut rects)?;
    assert_eq!(
        layout.range_to_document(layout.range_to_display(selection)?)?,
        selection
    );
    println!("Selected text and mention {rects:?}");

    let marked = host.compose("ni");
    let preview = host.layout()?;
    preview.marked_rects(&marked, &mut rects)?;
    let anchor = preview.ime_anchor_rect(Some(&marked), marked.focus())?;
    println!("Preedit {rects:?}, candidate anchor {anchor:?}");
    host.commit("你")?;
    let committed = host.document.clone();
    assert!(host.undo());
    assert_eq!(host.document, before);
    assert!(host.redo());
    assert_eq!(host.document, committed);
    println!(
        "Restored {} @{} {}",
        committed.title.text(),
        committed.mention.raw(),
        committed.body.text()
    );
    Ok(())
}
