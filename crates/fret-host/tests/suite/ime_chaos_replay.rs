//! The shared editor scenarios run on every desktop. Native traces use the
//! current target's adapter, whose portable tests also run on every OS.
#![forbid(unsafe_code)]
use TextInputRequest::*;
use fret_core::{
    FocusMode, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeKind, NodeStyle,
    PointerButton, PointerId, Rect, SeatId, UiTree,
    text::{TextLayoutCache, target::*},
};
use fret_editor::{EditorView, SelectionRange, SelectionSet};
use fret_host::{TextSurfaceHostBridge, session::HostedSurface};
#[cfg(target_os = "linux")]
use fret_platform_linux::{
    LinuxImeAdapter, LinuxImeCapabilities, LinuxImeCommand as Command, LinuxImeEvent as Event,
};
#[cfg(target_os = "macos")]
use fret_platform_macos::{MacOsImeEvent as Apple, MacOsShadowState};
#[cfg(target_os = "windows")]
use fret_platform_windows::{
    Win32ImeEvent as Windows,
    store::{LockAccess, LockRequest, TextStore},
};
const TOKEN: [u64; 4] = [1, 2, 3, 4];

struct Fixture {
    ui: HostedSurface,
    bridge: TextSurfaceHostBridge,
    view: EditorView,
}
impl Fixture {
    fn new(id: u64) -> Self {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let node = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_focus(Some(node));
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(&mut tree);
        let mut view = EditorView::from_text("ab");
        view.set_focused(true, 0);
        view.attach_input(TextTargetStamp::new(
            id,
            1,
            tree.seat_stamp(SeatId::PRIMARY),
        ));
        view.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(1), SelectionRange::caret(2)],
            0,
            view.rope(),
        ));
        bridge.sync_focus(&mut tree, root, &mut view);
        let mut f = Self {
            ui: HostedSurface::new(tree, Default::default(), Default::default(), root),
            bridge,
            view,
        };
        f.sync();
        f
    }
    fn sync(&mut self) {
        self.view.prepare_frame(
            Rect::new(0., 0., 400., 180.),
            &mut TextLayoutCache::default(),
        );
        self.bridge.sync_ime(&mut self.ui, &mut self.view, (0., 0.));
    }
    fn stamp(&self) -> TextInputStamp {
        match self.view.input_projection() {
            TextInputProjection::Public(p) => p.stamp(),
            TextInputProjection::Protected(p) => p.edit_stamp(),
            _ => unreachable!(),
        }
    }
    fn apply(&mut self, request: TextInputRequest) {
        self.bridge.apply_input(&mut self.view, request).unwrap();
        self.sync();
    }
    fn mark(&mut self, pre: &str) {
        self.mark_with_clauses(pre, vec![]);
    }
    fn mark_with_clauses(&mut self, pre: &str, clauses: Vec<PreeditClause>) {
        let s = self.stamp();
        self.apply(SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: None,
            text: pre.into(),
            relative_selection_utf16: [pre.encode_utf16().count(); 2],
            clauses,
        });
        assert!(self.view.active_preedit().is_some());
    }
}
#[cfg(target_os = "linux")]
fn wayland() -> LinuxImeAdapter<[u64; 4]> {
    let mut l = LinuxImeAdapter::default();
    l.enable(TOKEN, LinuxImeCapabilities::negotiate(true, false));
    l.handle(TOKEN, Event::Enabled);
    l
}
#[cfg(target_os = "windows")]
fn windows() -> TextStore {
    let mut w = TextStore::default();
    w.set_stamp(TOKEN);
    w.publish("a😀b", [1, 1]).unwrap();
    w.enable();
    assert_eq!(w.pop_stamped(), Some((TOKEN, Windows::Enabled)));
    assert_eq!(
        w.request_lock(LockAccess::ReadWrite, true, false),
        LockRequest::Granted
    );
    w
}
#[test]
fn blur_and_late_commit() {
    let mut f = Fixture::new(1);
    f.mark("ni");
    let expected = f.stamp();
    f.ui.tree.set_focus(None);
    f.bridge.sync_focus(&mut f.ui.tree, f.ui.root, &mut f.view);
    assert!(
        f.bridge
            .apply_input(
                &mut f.view,
                CommitComposition {
                    expected,
                    text: "你".into()
                }
            )
            .is_err()
    );
    assert!(f.view.active_preedit().is_none());
    assert_eq!(f.view.rope().to_string(), "ab");
    #[cfg(target_os = "linux")]
    {
        let mut l = wayland();
        l.handle(TOKEN, Event::Preedit("ni".into(), None));
        l.retire();
        assert!(l.handle(TOKEN, Event::Commit("你".into())).is_none());
    }
    #[cfg(target_os = "macos")]
    {
        let mut m = MacOsShadowState::default();
        m.publish(TOKEN, "ab", [1, 1]);
        m.set_marked_text("ni".into(), 2..2, None, vec![]);
        m.disable();
        assert!(!m.insert_text("你".into(), None));
        assert!(!m.has_events());
    }
    #[cfg(target_os = "windows")]
    {
        let mut w = windows();
        w.start_composition(1..1);
        w.disable();
        w.end_composition();
        assert!(!w.has_events());
    }
}
#[test]
fn double_empty_followed_by_commit_is_one_primary_edit() {
    let mut f = Fixture::new(1);
    f.mark("ni");
    for _ in 0..2 {
        f.apply(CancelComposition {
            expected: f.stamp(),
        });
    }
    f.apply(InsertText {
        expected: f.stamp(),
        text: "你".into(),
    });
    assert_eq!(f.view.rope().to_string(), "a你b");
    assert!(f.view.active_preedit().is_none());
}
#[test]
fn window_document_and_surrogate_boundaries() {
    let mut f = Fixture::new(1);
    let expected = f.stamp();
    f.apply(InsertText {
        expected,
        text: "😀".into(),
    });
    for end in [2, 5, usize::MAX] {
        let s = f.stamp();
        let request = ReplaceRange {
            expected_target: s.target,
            expected_content: s.content,
            range_utf16: fret_core::Utf16Range::new(1, end),
            text: "x".into(),
        };
        assert!(f.bridge.apply_input(&mut f.view, request).is_err());
    }
    assert_eq!(f.view.rope().to_string(), "a😀b");
}
#[cfg(target_os = "macos")]
#[test]
fn appkit_mark_clear_insert_trace() {
    let mut m = MacOsShadowState::default();
    m.publish(TOKEN, "ab", [1, 1]);
    m.set_marked_text("ni".into(), 2..2, None, vec![]);
    for first in [true, false] {
        assert_eq!(m.set_marked_text(String::new(), 0..0, None, vec![]), first);
    }
    m.insert_text("你".into(), None);
    assert_eq!(m.substring(0..3).unwrap(), "a你b");
    let mut f = Fixture::new(1);
    while let Some((token, event)) = m.pop_event() {
        assert_eq!(token, TOKEN);
        let expected = f.stamp();
        match event {
            Apple::SetMarkedText { text, .. } => f.mark(&text),
            Apple::CancelComposition { .. } => f.apply(CancelComposition { expected }),
            Apple::InsertText { text, .. } => f.apply(InsertText {
                expected,
                text: text.as_str().into(),
            }),
            _ => unreachable!(),
        }
    }
    assert_eq!(f.view.rope().to_string(), "a你b");
    assert!(m.substring(0..4).is_none());
    assert!(m.substring(0..usize::MAX).is_none());
}
#[cfg(target_os = "linux")]
#[test]
fn wayland_mark_clear_and_delete_trace() {
    let mut l = wayland();
    let mut f = Fixture::new(1);
    for event in [
        Event::Preedit("ni".into(), None),
        Event::Preedit(String::new(), None),
        Event::Preedit(String::new(), None),
        Event::Commit("你".into()),
    ] {
        let expected = f.stamp();
        match l.handle(TOKEN, event) {
            Some(Command::SetMarkedText { text, .. }) => f.mark(&text),
            Some(Command::CancelComposition) => f.apply(CancelComposition { expected }),
            Some(Command::Commit(t)) => f.apply(InsertText {
                expected,
                text: t.as_str().into(),
            }),
            None => (),
            _ => unreachable!(),
        }
    }
    assert_eq!(f.view.rope().to_string(), "a你b");
    l.publish(TOKEN, "a😀b".into(), [1, 1]);
    for n in [1, 3, 6, 20_000, usize::MAX] {
        assert!(
            l.handle(
                TOKEN,
                Event::DeleteSurrounding {
                    before_bytes: 0,
                    after_bytes: n
                }
            )
            .is_none()
        );
    }
    assert!(
        l.handle(
            TOKEN,
            Event::DeleteSurrounding {
                before_bytes: 0,
                after_bytes: 4
            }
        )
        .is_some()
    );
}
#[cfg(target_os = "windows")]
#[test]
fn tsf_replace_and_select_trace() {
    let mut w = windows();
    let mut f = Fixture::new(1);
    f.apply(InsertText {
        expected: f.stamp(),
        text: "😀".into(),
    });
    for end in [2, 5, usize::MAX] {
        assert!(w.replace(1..end, &[]).is_err());
    }
    w.replace(1..3, &[0x4f60]).unwrap();
    w.set_selection([2, 1]).unwrap();
    w.finish_lock();
    w.set_stamp([9; 4]);
    let Some((
        TOKEN,
        Windows::ReplaceRange {
            range,
            text,
            selection,
        },
    )) = w.pop_stamped()
    else {
        panic!("missing stamped replacement")
    };
    let s = f.stamp();
    f.apply(ReplaceRange {
        expected_target: s.target,
        expected_content: s.content,
        range_utf16: fret_core::Utf16Range::new(range.start, range.end),
        text: text.as_str().into(),
    });
    let s = f.stamp();
    f.apply(SetSelection {
        expected_target: s.target,
        expected_content: s.content,
        selection_utf16: selection,
    });
    assert_eq!(f.view.rope().to_string(), "a你b");
    assert_eq!(
        f.ui.custom_ime().unwrap().surrounding_selection_utf16(),
        [2, 1]
    );
}
#[test]
fn undo_paste_and_primary_paste_during_composition() {
    let mut f = Fixture::new(1);
    f.mark("ni");
    let before = f.stamp();
    for event in ["z", "v"]
        .map(|key| InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Character(key.into()),
                Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        })
        .into_iter()
        .chain([InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Middle,
            point: [8., 8.],
        }])
    {
        f.bridge.observe_pre_dispatch(&f.ui.tree, &event);
        let mut response = InputResponse::default().with(|r| r.target = Some(f.bridge.node()));
        assert!(
            f.bridge
                .route(&mut f.ui, &event, &mut response, &mut f.view)
                .is_none()
        );
        assert_eq!(f.stamp(), before);
        assert_eq!(f.view.rope().to_string(), "ab");
    }
    f.apply(CommitComposition {
        expected: before,
        text: "你".into(),
    });
    assert_eq!(f.view.rope().to_string(), "a你b");
}
#[test]
fn primary_only_and_secondary_restoration() {
    let mut f = Fixture::new(1);
    let selections = f.view.selection().clone();
    assert_eq!(selections.iter().count(), 2);
    f.mark("nih");
    f.apply(CancelComposition {
        expected: f.stamp(),
    });
    assert_eq!(f.view.selection(), &selections);
    f.mark("ni");
    f.apply(CommitComposition {
        expected: f.stamp(),
        text: "你".into(),
    });
    assert_eq!(f.view.rope().to_string(), "a你b");
}
#[test]
fn protected_input_never_exports_document() {
    #[cfg(target_os = "windows")]
    {
        let mut w = windows();
        w.protect(TOKEN);
        assert!(w.text().is_err());
        assert!(w.text_extent(0..0).is_err());
        assert!(w.protected_input(Windows::Commit("secret".into())));
        assert!(!format!("{w:?}").contains("secret"));
    }
    #[cfg(target_os = "macos")]
    {
        let mut m = MacOsShadowState::default();
        m.protect(TOKEN);
        assert!(m.insert_text("secret".into(), None));
        assert!(m.substring(0..0).is_none());
        assert!(!format!("{m:?}").contains("secret"));
    }
    #[cfg(target_os = "linux")]
    {
        let mut l = wayland();
        l.enable(TOKEN, LinuxImeCapabilities::negotiate(true, true));
        assert!(!l.publish(TOKEN, "secret".into(), [0, 0]));
        assert!(!format!("{l:?}").contains("secret"));
    }
    let mut f = Fixture::new(1);
    f.view.set_protected(true);
    let expected = f.stamp();
    f.apply(InsertText {
        expected,
        text: "secret".into(),
    });
    assert!(f.ui.custom_ime().is_none());
    assert_eq!(f.view.rope().to_string(), "asecretb");
}
#[test]
fn focus_switch_and_four_axis_publication_races() {
    let a = Fixture::new(1);
    let mut b = Fixture::new(2);
    let expected = a.stamp();
    assert!(
        b.bridge
            .apply_input(
                &mut b.view,
                InsertText {
                    expected,
                    text: "old".into()
                }
            )
            .is_err()
    );
    assert_eq!(b.view.rope().to_string(), "ab");
    for i in 0..4 {
        let mut stale = expected;
        match i {
            0 => stale.target.session_gen += 1,
            1 => stale.content.doc_rev += 1,
            2 => stale.composition.selection_gen += 1,
            _ => stale.geometry.presentation_gen += 1,
        }
        assert_ne!(stale, expected);
        // The publication fence compares every axis. Core permits geometry-only changes for edits.
        let request = InsertText {
            expected: stale,
            text: "old".into(),
        };
        assert_eq!(request.validate_stamp(expected).is_ok(), i == 3);
        #[cfg(target_os = "linux")]
        {
            let mut l = LinuxImeAdapter::default();
            l.enable(expected, LinuxImeCapabilities::negotiate(true, false));
            l.handle(expected, Event::Enabled);
            assert!(l.handle(stale, Event::Commit("old".into())).is_none());
        }
    }
}

#[test]
fn conversion_segments_survive_the_projection_and_end_with_the_mark() {
    use fret_core::{Utf16Range, text::TextDecorationStyle};
    let mut f = Fixture::new(7);
    let runs = vec![
        PreeditClause::new(
            Utf16Range::new(0, 1),
            PreeditClauseStyle::Raw,
            TextDecorationStyle::Solid,
        ),
        PreeditClause::new(
            Utf16Range::new(1, 3),
            PreeditClauseStyle::TargetSelected,
            TextDecorationStyle::Solid,
        ),
        PreeditClause::new(
            Utf16Range::new(3, 4),
            PreeditClauseStyle::Converted,
            TextDecorationStyle::Solid,
        ),
        PreeditClause::new(
            Utf16Range::new(4, 5),
            PreeditClauseStyle::Error,
            TextDecorationStyle::Wavy,
        ),
    ];
    f.mark_with_clauses("a😀文字", runs.clone());
    let TextInputProjection::Public(p) = f.view.input_projection() else {
        panic!("missing projection")
    };
    assert_eq!(p.marked().unwrap().clauses(), runs);
    f.apply(UnmarkText {
        expected: f.stamp(),
    });
    assert!(f.view.active_preedit().is_none());
    assert_eq!(f.view.rope().to_string(), "aa😀文字b");
}

#[cfg(target_os = "windows")]
#[test]
fn imm32_attribute_runs_and_protected_terminal_packets() {
    use fret_platform_windows::store::{PreeditClauseStyle::*, attribute_clauses};
    let mut w = windows();
    w.protect(TOKEN);
    assert_eq!(w.pop_stamped(), Some((TOKEN, Windows::Enabled)));
    let runs = attribute_clauses("a😀文字", &[0, 1, 1, 2, 4]);
    assert_eq!(
        runs,
        [
            (0..1, Raw),
            (1..3, TargetSelected),
            (3..4, Converted),
            (4..5, Error)
        ]
    );
    assert!(w.protected_input(Windows::Preedit {
        text: "a😀文字".into(),
        selection_utf8: Some((1, 5)),
        replacement_utf16: None,
        clauses: runs
    }));
    assert!(w.protected_input(Windows::Commit("文".into())));
    w.disable();
    assert!(w.pop_stamped().is_none());
    assert!(!w.protected_input(Windows::Commit("late".into())));
}

#[cfg(target_os = "macos")]
#[test]
fn appkit_plain_typing_uses_the_same_multi_cursor_gesture_as_the_gallery() {
    let mut f = Fixture::new(4);
    let mut shadow = MacOsShadowState::default();
    assert!(shadow.publish(TOKEN, "ab", [1, 1]));
    assert!(shadow.insert_text("X".into(), None));
    let Some((
        TOKEN,
        Apple::InsertText {
            kind: fret_platform_macos::InsertKind::DirectTyping,
            text,
            ..
        },
    )) = shadow.pop_event()
    else {
        panic!()
    };
    f.bridge.set_multi_cursor(true);
    let mut response = InputResponse::default();
    let event = InputEvent::TextCommit(text.into());
    let Some(fret_host::text_surface::TextGesture::Type(value)) =
        f.bridge
            .route(&mut f.ui, &event, &mut response, &mut f.view)
    else {
        panic!()
    };
    assert!(response.consumed);
    f.view
        .insert_text(value, fret_core::text::BeforeInputKind::InsertText, 0)
        .unwrap();
    assert_eq!(f.view.rope().to_string(), "aXbX");
}

#[test]
fn geometry_changes_during_composition_do_not_invalidate_commit() {
    let mut f = Fixture::new(5);
    f.mark("ni");
    let expected = f.stamp();
    f.view.prepare_frame(
        Rect::new(20., 10., 240., 120.),
        &mut TextLayoutCache::default(),
    );
    let current = f.stamp();
    assert_eq!(current.composition, expected.composition);
    assert_eq!(current.content, expected.content);
    assert_ne!(current.geometry, expected.geometry);
    f.apply(CommitComposition {
        expected,
        text: "你".into(),
    });
    assert_eq!(f.view.rope().to_string(), "a你b");
}

impl Fixture {
    fn dispatch<'a>(
        &mut self,
        device: fret_core::InputDeviceId,
        event: &'a InputEvent,
    ) -> (
        InputResponse,
        Option<fret_host::text_surface::TextGesture<'a>>,
    ) {
        self.bridge
            .observe_device_input(&self.ui.tree, device, event);
        let mut response = self.ui.tree.dispatch_with_pointer_options(
            self.ui.root,
            event.clone(),
            Default::default(),
            fret_core::input::PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        );
        let gesture = self
            .bridge
            .route(&mut self.ui, event, &mut response, &mut self.view);
        (response, gesture)
    }
    fn shortcut(&mut self, letter: &str) -> Option<fret_host::text_surface::TextGesture<'static>> {
        use fret_host::text_surface::TextGesture::*;
        let key = InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Character(letter.into()),
                self.ui.tree.shortcut_platform().primary_modifiers(),
            ),
            repeat: false,
        };
        match self.dispatch(Default::default(), &key).1 {
            Some(Copy) => Some(Copy),
            Some(Cut) => Some(Cut),
            Some(Paste) => Some(Paste),
            None => None,
            other => panic!("unexpected gesture {other:?}"),
        }
    }
}

#[test]
fn device_routed_typing_does_not_require_public_surrounding_text() {
    use fret_core::{InputDeviceId, text::BeforeInputKind};
    use fret_host::text_surface::TextGesture;
    for (seat, protected) in [
        (SeatId::PRIMARY, true),
        (SeatId(2), false),
        (SeatId(2), true),
        (SeatId::PRIMARY, false),
    ] {
        for multi in [false, true] {
            let mut f = Fixture::new(44);
            if !multi {
                f.view.set_selection(SelectionSet::caret(1));
            }
            let device = InputDeviceId(23);
            f.ui.tree.set_pointer_device_seat(device, seat);
            if seat != SeatId::PRIMARY {
                f.ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
                assert!(
                    f.ui.tree
                        .set_focus_for_seat(f.ui.root, seat, f.bridge.node())
                );
                f.bridge.sync_focus(&mut f.ui.tree, f.ui.root, &mut f.view);
                f.view
                    .attach_input(TextTargetStamp::new(44, 2, f.ui.tree.seat_stamp(seat)));
            }
            f.view.set_protected(protected);
            f.bridge.set_multi_cursor(multi);
            let kinds = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let record = kinds.clone();
            f.view.set_before_input_hook(move |ev| {
                record.lock().unwrap().push(ev.kind());
                fret_core::text::BeforeInputDecision::Accept
            });
            for c in ["x", "y"] {
                f.sync();
                assert_eq!(
                    f.ui.custom_ime().is_none(),
                    protected || seat != SeatId::PRIMARY
                );
                let key = InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Character(c.into()), Modifiers::default()),
                    repeat: false,
                };
                let (response, gesture) = f.dispatch(device, &key);
                assert_eq!(response.seat, seat);
                assert!(response.accepts_text && response.consumed && gesture.is_none());
                let commit = InputEvent::TextCommit(c.into());
                let (response, gesture) = f.dispatch(device, &commit);
                assert!(response.consumed);
                assert_eq!(response.seat, seat);
                match gesture.unwrap() {
                    TextGesture::Type(s) if multi => assert!(
                        f.view
                            .insert_text(
                                s,
                                BeforeInputKind::InsertText,
                                f.ui.tree.frame_monotonic_ns() / 1_000_000
                            )
                            .unwrap()
                    ),
                    TextGesture::InputApplied if !multi => (),
                    other => panic!("unexpected gesture {other:?}"),
                }
            }
            assert_eq!(
                f.view.rope().to_string(),
                if multi { "axybxy" } else { "axyb" }
            );
            assert_eq!(*kinds.lock().unwrap(), [BeforeInputKind::InsertText; 2]);
            assert!(f.view.undo().unwrap());
            assert_eq!(f.view.rope().to_string(), "ab");
        }
    }
}

#[test]
fn live_host_permissions_revoke_native_and_accessible_edits_before_republication() {
    use accesskit::{Action, ActionData, ActionRequest, TreeId};
    use fret_core::semantics::{SemanticsFlags as Flags, SemanticsNode};
    use fret_host::{
        a11y::{Accessibility, ActionResult, GraftTarget},
        text_surface::TextGesture,
    };
    for ancestor in [false, true] {
        for flag in [Flags::READ_ONLY, Flags::SECRET, Flags::DISABLED] {
            let mut f = Fixture::new(54);
            f.view.set_selection(SelectionSet::caret(1));
            f.sync();
            let leaf = f.bridge.node();
            let owner = if ancestor { f.ui.root } else { leaf };
            let mut bridge = Accessibility::default();
            bridge.set_active(true);
            bridge.begin_custom_text_publish(&f.ui.tree, f.ui.root, TreeId::ROOT);
            f.bridge
                .publish(&f.ui.tree, &mut bridge, &f.view, (0., 0.))
                .unwrap();
            bridge.finish_custom_text_publish();
            let updates = bridge.update(
                &f.ui.tree,
                f.ui.root,
                &mut TextLayoutCache::new(),
                GraftTarget {
                    tree_id: TreeId::ROOT,
                    scale: 1.,
                },
            );
            let parent = bridge.published_id(leaf).unwrap();
            let selection = *updates
                .iter()
                .flat_map(|u| &u.nodes)
                .find(|(id, _)| *id == parent)
                .unwrap()
                .1
                .text_selection()
                .unwrap();
            let replace = || ActionRequest {
                target_node: parent,
                target_tree: TreeId::ROOT,
                action: Action::ReplaceSelectedText,
                data: Some(ActionData::Value("x".into())),
            };
            assert!(matches!(
                bridge.action(&mut f.ui.tree, replace()),
                ActionResult::CustomText(..)
            ));
            assert!(f.ui.custom_ime().is_some());
            f.ui.tree
                .node_mut(owner)
                .unwrap()
                .set_semantics(Some(SemanticsNode::default().with(|s| s.flags = flag)))
                .unwrap();
            assert!(f.ui.custom_ime().is_none());
            assert_eq!(
                bridge.action(&mut f.ui.tree, replace()),
                ActionResult::Ignored
            );
            assert_eq!(
                bridge.action(
                    &mut f.ui.tree,
                    ActionRequest {
                        action: Action::SetTextSelection,
                        data: Some(ActionData::SetTextSelection(selection)),
                        ..replace()
                    }
                ),
                ActionResult::Ignored
            );
            f.sync();
            assert!(f.ui.custom_ime().is_none());
            assert_eq!(
                matches!(f.shortcut("c"), Some(TextGesture::Copy)),
                flag == Flags::READ_ONLY
            );
            assert!(f.shortcut("x").is_none());
            assert_eq!(
                matches!(f.shortcut("v"), Some(TextGesture::Paste)),
                flag == Flags::SECRET
            );
            let _ = f.dispatch(Default::default(), &InputEvent::TextCommit("!".into()));
            assert_eq!(
                f.view.rope().to_string(),
                if flag == Flags::SECRET { "a!b" } else { "ab" }
            );
            f.ui.tree
                .node_mut(owner)
                .unwrap()
                .set_semantics(None)
                .unwrap();
            assert_eq!(
                bridge.action(&mut f.ui.tree, replace()),
                ActionResult::Ignored
            );
        }
    }
}

#[test]
fn retained_overlay_reopening_rotates_the_parent_and_all_run_addresses() {
    use accesskit::TreeId;
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};
    use fret_host::a11y::{Accessibility, GraftTarget};
    let mut f = Fixture::new(23);
    let mut a11y = Accessibility::default();
    a11y.set_active(true);
    let layer = f.ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    let node = f.bridge.node();
    f.ui.tree.append_child(layer, node).unwrap();
    let open =
        f.ui.tree
            .open_presentation(OpenPresentation::surface(
                f.ui.root,
                Layer::new(layer, LayerKind::Persistent),
            ))
            .unwrap();
    let publish = |f: &mut Fixture, a11y: &mut Accessibility| {
        a11y.begin_custom_text_publish(&f.ui.tree, f.ui.root, TreeId::ROOT);
        f.bridge
            .publish(&f.ui.tree, a11y, &f.view, (0., 0.))
            .unwrap();
        a11y.finish_custom_text_publish();
        let updates = a11y.update(
            &f.ui.tree,
            f.ui.root,
            &mut TextLayoutCache::new(),
            GraftTarget {
                tree_id: TreeId::ROOT,
                scale: 1.,
            },
        );
        let parent = a11y.published_id(node).unwrap();
        let runs = updates
            .iter()
            .flat_map(|u| &u.nodes)
            .find(|(id, _)| *id == parent)
            .unwrap()
            .1
            .children()
            .to_vec();
        assert!(!runs.is_empty());
        (parent, runs)
    };
    let (first, runs) = publish(&mut f, &mut a11y);
    assert!(a11y.retain_custom_text(&f.ui.tree, node, &f.view));
    assert!(f.ui.tree.close_presentation(open));
    let next =
        f.ui.tree
            .open_presentation(OpenPresentation::surface(
                f.ui.root,
                Layer::new(layer, LayerKind::Persistent),
            ))
            .unwrap();
    assert_ne!(next, open);
    assert!(!a11y.retain_custom_text(&f.ui.tree, node, &f.view));
    let (second, new_runs) = publish(&mut f, &mut a11y);
    assert_ne!(first, second);
    for old in runs {
        assert!(!new_runs.contains(&old));
        assert_eq!(a11y.published_node(TreeId::ROOT, old), None);
    }
    f.ui.tree.retire_occupant(node).unwrap();
    f.bridge.invalidate_geometry();
    let (third, final_runs) = publish(&mut f, &mut a11y);
    assert_ne!(second, third);
    assert!(new_runs.iter().all(|r| !final_runs.contains(r)));
}
