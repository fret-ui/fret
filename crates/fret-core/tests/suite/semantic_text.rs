use fret_core::text::{Affinity, Caret, TextDirection, TextEditConfig, TextLayoutCache};
use fret_core::{
    ChangeSource, FocusMode, InputEvent, NodeId, NodeKind, NodeStyle, UiTree, UiValue, Utf16Range,
};
use fret_render::Rect;

fn editor(value: &str) -> (UiTree, NodeId) {
    let mut tree = UiTree::new();
    let id = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.set_text_input(id, Some(TextEditConfig::default()));
    assert!(tree.set_focus_in(id, id));
    (tree, id)
}

#[test]
fn selection_rejects_old_or_invalid_positions_and_keeps_rtl_affinities() {
    let (mut tree, id) = editor("א😀e\u{301}ב");
    let (mut other_tree, other_id) = editor("א😀e\u{301}ב");
    let edit = tree.text_edit(id).unwrap();
    let revision = edit.doc_revision();
    let initial = edit.visual_selection();
    let current = [(5, Affinity::Upstream), (1, Affinity::Downstream)];
    assert!(
        !other_tree.validate_and_apply_text_selection(other_id, revision, current[0], current[1])
    );
    for invalid in [2, 4, 7, usize::MAX] {
        assert!(!tree.validate_and_apply_text_selection(
            id,
            revision,
            current[0],
            (invalid, Affinity::Downstream)
        ));
        assert_eq!(tree.text_edit(id).unwrap().visual_selection(), initial);
        assert_eq!(tree.text_edit(id).unwrap().doc_revision(), revision);
    }
    assert!(tree.validate_and_apply_text_selection(id, revision, current[0], current[1]));
    let edit = tree.text_edit(id).unwrap();
    let reversed = [
        Caret {
            byte: 9,
            affinity: Affinity::Upstream,
        },
        Caret {
            byte: 2,
            affinity: Affinity::Downstream,
        },
    ];
    assert_eq!(edit.visual_selection(), reversed);
    assert!(edit.doc_revision() > revision);
    assert!(!tree.validate_and_apply_text_selection(id, revision, current[1], current[0]));
    assert_eq!(tree.text_edit(id).unwrap().visual_selection(), reversed);
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn run_epoch_tracks_reflow_bidi_and_text_with_stable_geometry_refreshes() {
    let value = "שלום 123 e\u{301} 😀";
    let (mut tree, id) = editor(value);
    tree.set_text_input(
        id,
        Some(TextEditConfig::default().with(|config| config.multiline = true)),
    );
    let set_width = |tree: &mut UiTree, width| {
        tree.node_mut(id)
            .unwrap()
            .set_bounds(Rect::new(0., 0., width, 100.))
            .unwrap();
    };
    set_width(&mut tree, 300.);
    let mut cache = TextLayoutCache::new();
    assert!(cache.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    let epoch = |tree: &UiTree| tree.text_edit(id).unwrap().text_run_epoch();
    let revision = tree.text_edit(id).unwrap().doc_revision();
    cache.refresh_editor(&mut tree, id, id).unwrap();
    let wide = epoch(&tree);
    let runs = cache.semantic_runs(&tree, id).unwrap();
    assert!(runs.iter().any(|run| run.direction() == TextDirection::Rtl));
    assert!(runs.iter().any(|run| run.direction() == TextDirection::Ltr));
    assert_eq!(
        runs.iter()
            .map(|run| &value[run.bytes()])
            .collect::<String>(),
        value
    );
    cache.refresh_editor(&mut tree, id, id).unwrap();
    assert_eq!(epoch(&tree), wide);
    set_width(&mut tree, 42.);
    cache.refresh_editor(&mut tree, id, id).unwrap();
    let narrow = epoch(&tree);
    assert!(narrow > wide);
    assert!(
        cache
            .semantic_runs(&tree, id)
            .unwrap()
            .iter()
            .any(|run| run.line() > 0)
    );
    assert!(
        tree.node_mut(id)
            .unwrap()
            .apply_property("text-direction", &UiValue::from("ltr"))
    );
    assert!(epoch(&tree) > narrow);
    let styled = epoch(&tree);
    assert!(cache.set_bidi_isolates(&mut tree, id, std::slice::from_ref(&(9..12))));
    assert!(epoch(&tree) > styled);
    assert_eq!(tree.text_edit(id).unwrap().doc_revision(), revision);

    let isolated = epoch(&tree);
    assert!(tree.set_text_selection_utf16(id, [0, 0]));
    assert_eq!(epoch(&tree), isolated);
    assert!(tree.paste_text(id, "字", ChangeSource::Keyboard));
    assert!(epoch(&tree) > isolated);
}

fn preedit(tree: &mut UiTree, id: NodeId, text: &str, selected: Option<Utf16Range>) -> bool {
    tree.dispatch(
        id,
        InputEvent::ImePreedit {
            text: text.into(),
            selection_utf16: selected,
        },
        Default::default(),
    )
    .consumed
}

#[test]
fn dispatch_reuses_the_incoming_text_for_full_draft_preedits_at_24_bytes() {
    use smol_str::SmolStr;

    let (mut tree, id) = editor("");
    let authoritative = SmolStr::new("abcdefghijklmnopqrstuvwx");
    let candidates = [
        SmolStr::new("春夏秋冬春夏秋冬"),
        SmolStr::new("🦀🦀🦀🦀🦀🦀"),
    ];
    let allocation = allocation_counter::measure(|| {
        tree.set_text_authoritative(id, authoritative.clone())
            .unwrap();
        assert_eq!(tree.text_edit(id).unwrap().draft(), authoritative.as_str());
        tree.set_text_authoritative(id, "").unwrap();
        for candidate in &candidates {
            assert_eq!(candidate.len(), 24);
            let result = tree.dispatch(
                id,
                InputEvent::ImePreedit {
                    text: candidate.clone(),
                    selection_utf16: None,
                },
                Default::default(),
            );
            assert!(result.consumed);
            assert_eq!(tree.text_edit(id).unwrap().draft(), candidate.as_str());
            assert_eq!(tree.text_content(id).unwrap().as_str(), candidate.as_str());
        }
        assert!(tree.discard_text_preedit(id, id));
    });
    assert_eq!((allocation.count_total, allocation.bytes_total), (0, 0));
}

#[test]
fn ime_rejects_split_surrogates_and_selects_whole_combining_clusters() {
    let (mut tree, id) = editor("e");
    let revision = tree.text_edit(id).unwrap().doc_revision();
    assert!(!preedit(&mut tree, id, "😀", Some(Utf16Range::new(1, 2))));
    assert_eq!(tree.text_edit(id).unwrap().doc_revision(), revision);
    assert!(preedit(
        &mut tree,
        id,
        "\u{301}😀",
        Some(Utf16Range::new(0, 1))
    ));
    assert_eq!(tree.marked_range_utf16(id), Some(Utf16Range::new(1, 4)));
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(0, 2)));
    assert!(preedit(
        &mut tree,
        id,
        "\u{301}😀",
        Some(Utf16Range::new(1, 1))
    ));
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(2, 2)));
    assert!(tree.discard_text_preedit(id, id));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "e");
    assert_eq!(tree.selected_range_utf16(id), Some(Utf16Range::new(1, 1)));
}

#[test]
fn long_relations_preserve_the_first_occurrence_for_authored_and_overlay_targets() {
    use fret_core::semantics::{ControlSemantics, SemanticsNode, SemanticsRole};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let mut target = || {
        tree.spawn_child(root, NodeKind::Box, Default::default())
            .unwrap()
    };
    let ids: Vec<_> = (0..512).map(|_| target()).collect();
    let extra = target();
    let mut semantic = SemanticsNode::new(SemanticsRole::Button);
    let duplicates = || ids.iter().rev().copied().chain(ids.iter().copied());
    assert!(semantic.set_labelled_by_targets(duplicates()));
    assert!(semantic.set_described_by_targets(duplicates()));
    assert!(!semantic.set_labelled_by_targets(duplicates()));
    assert!(
        semantic
            .described_by_targets()
            .eq(ids.iter().rev().copied())
    );

    let preferred = ids[17];
    tree.node_mut(root)
        .unwrap()
        .set_semantics(Some(semantic))
        .unwrap();
    tree.set_control_semantics(
        root,
        Some(ControlSemantics::default().with(|semantics| {
            semantics.role = SemanticsRole::Button;
            semantics.labelled_by = Some(preferred);
            semantics.additional_labels = [ids[0], extra, ids[256], extra].into_iter().collect();
        })),
    );
    let semantic = tree.semantic_node(root).unwrap();
    assert!(
        semantic.labelled_by_targets().eq(std::iter::once(preferred)
            .chain(ids.iter().rev().copied().filter(|&id| id != preferred))
            .chain(std::iter::once(extra)))
    );
}
