//! Map resolved host gestures to the code editor's selection, indentation and history commands.
use super::Inspector;
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, UiTree,
    text::{BeforeInputKind, TextLayoutCache},
};
use fret_editor::{CommandId, EditorModifiers, HistoryGroupKind, Movement, SelectionSet};
use fret_host::{
    session::HostedSurface,
    text_surface::{ClipboardPort, ClipboardRead, TextGesture, normalize_lf},
};
impl Inspector {
    pub(in super::super) fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        clipboard: &mut impl ClipboardPort,
        text: &mut TextLayoutCache,
    ) {
        let before = self.surface.revision();
        self.bridge
            .set_multi_cursor(!self.surface.selection().is_single());
        let gesture = self.bridge.route(ui, event, response, &mut self.surface);
        if let Some(gesture) = gesture {
            let shift =
                matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.modifiers.shift);
            let repaint = if let TextGesture::Scroll(delta) = gesture {
                let point = match *event {
                    InputEvent::Wheel { point, .. } | InputEvent::TrackpadScroll { point, .. } => {
                        point
                    }
                    _ => unreachable!("scroll gesture requires a wheel event"),
                };
                let rest = self.surface.scroll_at(point, delta);
                self.bridge
                    .finish_wheel_remainder(ui, event, response, delta, rest);
                rest != delta
            } else {
                self.command(gesture, shift, &mut ui.tree, clipboard, text)
            };
            if repaint {
                self.bridge.invalidate_geometry();
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
            if before != self.surface.revision() {
                self.transient_error = None;
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            self.publish_status(&mut ui.store);
        }
        self.sync_custom_ime(ui, text);
    }
    fn command(
        &mut self,
        gesture: TextGesture<'_>,
        shift: bool,
        tree: &mut UiTree,
        clipboard: &mut impl ClipboardPort,
        text: &mut TextLayoutCache,
    ) -> bool {
        use TextGesture::*;
        let now = tree.frame_monotonic_ns() / 1_000_000;
        let view = &mut self.surface;
        let width = view.config().tab_width.clamp(1, 16);
        match gesture {
            Press {
                point,
                clicks,
                extend,
                toggle,
                column,
                time_ns,
            } => {
                let outcome = view.pointer_down(
                    point,
                    clicks,
                    EditorModifiers::new(extend, toggle, column),
                    time_ns,
                    text,
                );
                if outcome.press_owner != fret_editor::PointerPressOwner::Text {
                    self.bridge.cancel_deferred_alt();
                }
                return outcome.needs_repaint;
            }
            Motion {
                point,
                column_start,
            } => {
                if let Some((origin, time)) = column_start {
                    view.pointer_down(
                        origin,
                        1,
                        EditorModifiers::new(false, false, true),
                        time,
                        text,
                    );
                }
                return view.pointer_move(point, text).needs_repaint;
            }
            Release | Cancel => view.pointer_up(),
            Copy | Cut => {
                let mut ranges = view.selection().iter().filter(|r| !r.is_collapsed());
                let chunks = ranges.by_ref().enumerate().flat_map(|(i, r)| {
                    (i != 0)
                        .then_some("\n")
                        .into_iter()
                        .chain(view.rope().chunks_in(r.range()).expect("valid selection"))
                });
                let cut = matches!(gesture, Cut);
                match self.bridge.copy(clipboard, chunks) {
                    Ok(true) if cut => {
                        let _ = view.insert_text("", BeforeInputKind::DeleteByCut, now);
                    }
                    Ok(_) => self.transient_error = None,
                    Err(fret_core::text::TextInputError::Rejected) => {
                        self.transient_error = Some(if cut {
                            "Cut cancelled: selection exceeds copy limit"
                        } else {
                            "Copy rejected: selection exceeds copy limit"
                        });
                    }
                    Err(_) => {
                        self.transient_error = Some(if cut {
                            "Clipboard unavailable: cut cancelled"
                        } else {
                            "Clipboard unavailable: copy failed"
                        })
                    }
                }
            }
            Paste => {
                self.transient_error = match self.bridge.paste(clipboard) {
                    ClipboardRead::Ok(raw) if raw.is_empty() => None,
                    ClipboardRead::Ok(raw) => match view.paste(&normalize_lf(&raw), now) {
                        Ok(true) => None,
                        Ok(false) => Some("Paste rejected: expanded size exceeds editor limit"),
                        Err(_) => Some("Paste failed"),
                    },
                    ClipboardRead::OverLimit { .. } => {
                        Some("Paste rejected: clipboard exceeds 1 MiB limit")
                    }
                    ClipboardRead::Error => Some("Clipboard unavailable: paste failed"),
                }
            }
            Type(s) if !s.is_empty() => {
                use fret_core::text::TextInputTarget;
                let _ = view.type_text(
                    view.input_status().stamp(),
                    &normalize_lf(s),
                    tree.frame_monotonic_ns(),
                );
            }
            InputApplied => view.ensure_primary_caret_visible(text),
            ToggleComment => {
                let _ = view.toggle_line_comment(now);
            }
            Newline => {
                let _ = view.smart_newline(&" ".repeat(width), now);
            }
            Tab | BackTab => {
                if view.active_preedit().is_some() {
                    return false;
                }
                let backwards = shift || matches!(gesture, BackTab);
                let key = if backwards {
                    fret_editor::IdeKey::BackTab
                } else {
                    fret_editor::IdeKey::Tab
                };
                let previous = view.selection().primary();
                if view.handle_ide_key(key, 8, now).unwrap_or(false) {
                    if view.selection().primary() != previous {
                        view.ensure_primary_caret_visible(text);
                    }
                    return true;
                }
                let spaces = " ".repeat(width);
                let edit = if backwards {
                    view.selection().build_outdent(view.rope(), width)
                } else if view.selection().iter().any(|r| !r.is_collapsed()) {
                    view.selection().build_indent(view.rope(), &spaces)
                } else {
                    return view
                        .insert_text(&spaces, BeforeInputKind::InsertText, now)
                        .unwrap_or(false);
                };
                if let Ok(edit) = edit {
                    let (changes, selection) = edit.into_parts();
                    let _ =
                        view.apply_change_set(&changes, selection, now, HistoryGroupKind::Isolated);
                }
            }
            Escape if !view.selection().is_single() => view.collapse_to_primary(),
            Escape if !view.selection().primary().is_collapsed() => {
                view.set_selection(SelectionSet::caret(view.selection().primary().head))
            }
            Escape => self.bridge.release_tab(tree, true),
            other => {
                match other {
                    Horizontal(right) => view.move_horizontal(right, shift),
                    Vertical(delta) => view.move_vertical(delta, shift, text),
                    Page(down) => {
                        let height = view.layout_regions().code_rect.height;
                        let page = (height / view.viewport().extents().default_line_height())
                            .floor()
                            .max(1.) as isize;
                        view.move_vertical(if down { page } else { -page }, shift, text);
                    }
                    AllOccurrences => view.select_all_occurrences(),
                    NextOccurrence => view.select_next_occurrence(),
                    _ => {
                        let command = match other {
                            Undo => CommandId::Undo,
                            Redo => CommandId::Redo,
                            SelectAll => CommandId::SelectAll,
                            Backspace => CommandId::DeleteBackward,
                            Delete => CommandId::DeleteForward,
                            LineEdge(end) => {
                                let edge = if end {
                                    Movement::LineEnd
                                } else {
                                    Movement::LineStart
                                };
                                if shift {
                                    CommandId::Extend(edge)
                                } else {
                                    CommandId::Move(edge)
                                }
                            }
                            _ => return false,
                        };
                        let _ = view.execute_command(command, now);
                    }
                }
                view.ensure_primary_caret_visible(text);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::MockClipboard;
    use super::super::GalleryTheme;
    use super::*;
    use fret_core::{
        FocusMode, Modifiers, NodeKind, NodeStyle, PointerButton, PointerId,
        layout::{LayoutPass, Length, ViewportMetrics},
    };
    use fret_editor::{CompletionItem, CompletionSession};
    #[test]
    fn alt_completion_press_never_restarts_a_column_drag() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(600.);
                s.height = Length::Px(300.);
                s.focus_mode = FocusMode::All;
            }),
        );
        let mut inspector = Inspector::mount(&mut tree, root, "\n\n\n\n", GalleryTheme::Dark);
        tree.layout(LayoutPass::new(ViewportMetrics::new([600., 300.])));
        tree.set_focus(Some(root));
        tree.set_input_modifiers(Modifiers {
            alt: true,
            ..Default::default()
        });
        let mut cache = TextLayoutCache::default();
        inspector.surface.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("item", "${1:ok}$0")],
            "",
        ));
        let popup = inspector
            .surface
            .prepare_frame(tree.bounds(root).unwrap(), &mut cache)
            .completion_bounds()
            .unwrap();
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let id = PointerId::Mouse;
        let point = [popup.x + 5., popup.y + 5.];
        for e in [
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            },
            InputEvent::PointerMove {
                id,
                point: [point[0] + 80., point[1] + 60.],
                delta: [80., 60.],
            },
        ] {
            let mut r = ui.tree.dispatch(root, e.clone(), Default::default());
            if matches!(e, InputEvent::PointerDown { .. }) {
                assert!(
                    ui.tree
                        .pointer_press_modifiers_for_device(r.pointer_device, id)
                        .unwrap()
                        .alt
                );
            }
            inspector.input(
                &mut ui,
                &e,
                &mut r,
                &mut MockClipboard::default(),
                &mut cache,
            );
            assert_eq!(inspector.surface.revision(), 1);
            assert_eq!(inspector.surface.rope(), "ok\n\n\n\n");
            assert!(inspector.surface.snippet_active());
            assert_eq!(inspector.surface.selection().primary().range(), 0..2);
        }
    }

    #[test]
    fn shift_tab_routes_snippet_then_outdent_and_preserves_preedit() {
        use fret_core::{KeyCode, KeyStroke};
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.focus_mode = FocusMode::All;
                s.width = Length::Px(600.);
                s.height = Length::Px(300.);
            }),
        );
        let mut i = Inspector::mount(&mut tree, root, "    code", GalleryTheme::Dark);
        tree.layout(LayoutPass::new(ViewportMetrics::new([600., 300.])));
        tree.set_focus(Some(root));
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut cache = TextLayoutCache::default();
        let mut tab = |i: &mut Inspector, shift| {
            let mut stroke = KeyStroke::logical(KeyCode::Tab, Default::default());
            stroke.modifiers.shift = shift;
            let e = InputEvent::KeyDown {
                stroke,
                repeat: false,
            };
            i.bridge.observe_pre_dispatch(&ui.tree, &e);
            let mut response = ui.tree.dispatch(root, e.clone(), Default::default());
            i.input(
                &mut ui,
                &e,
                &mut response,
                &mut MockClipboard::default(),
                &mut cache,
            );
        };
        i.surface.set_selection(SelectionSet::caret(4));
        tab(&mut i, true);
        let n = i.surface.config().tab_width.clamp(1, 4);
        assert_eq!(i.surface.rope(), &"    code"[n..]);
        i.surface.set_selection(SelectionSet::caret(0));
        i.surface.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("demo", "${1:a}-${2:b}$0")],
            "",
        ));
        tab(&mut i, false);
        tab(&mut i, false);
        assert_eq!(i.surface.selection().primary().range(), 2..3);
        tab(&mut i, true);
        assert_eq!(i.surface.selection().primary().range(), 0..1);
        i.surface
            .ime_set_preedit(Some(fret_editor::ActivePreedit::new(0, "拼", 3..3)))
            .unwrap();
        tab(&mut i, false);
        tab(&mut i, true);
        assert_eq!(i.surface.active_preedit().unwrap().text, "拼");
        assert_eq!(i.surface.selection().primary().range(), 0..1);
    }
    #[test]
    fn snippet_navigation_reveals_both_distant_stops_without_an_edit() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        );
        let mut inspector = Inspector::mount(&mut tree, root, "", GalleryTheme::Dark);
        let mut cache = TextLayoutCache::default();
        inspector
            .surface
            .set_grammar(Box::new(fret_editor::RustGrammar));
        inspector
            .surface
            .add_layer(fret_editor::StickyScrollLayer::default());
        let bounds = fret_render::Rect::new(0., 0., 440., 140.);
        inspector.surface.prepare_frame(bounds, &mut cache);
        let template = format!(
            "fn example() {{\n${{1:top}}\n{}${{2:bottom}}\n}}$0",
            "work();\n".repeat(100)
        );
        inspector.surface.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("demo", &template)],
            "",
        ));
        inspector.surface.commit_completion_with_outcome(1).unwrap();
        inspector.surface.prepare_frame(bounds, &mut cache);
        let revision = inspector.surface.revision();
        for (gesture, word) in [(TextGesture::Tab, "bottom"), (TextGesture::BackTab, "top")] {
            assert!(inspector.command(
                gesture,
                false,
                &mut tree,
                &mut MockClipboard::default(),
                &mut cache
            ));
            let view = &mut inspector.surface;
            assert_eq!(
                view.rope()
                    .slice(view.selection().primary().range())
                    .unwrap()
                    .to_cow(),
                word
            );
            assert_eq!(view.revision(), revision);
            let frame = view.prepare_frame(bounds, &mut cache);
            if word == "bottom" {
                assert!(frame.top_occlusion_px() > 0.);
            }
            let caret = frame.primary_caret().unwrap();
            assert!(
                caret.y >= bounds.y + frame.top_occlusion_px()
                    && caret.y + caret.height <= bounds.height + 0.1
            );
        }
    }
}
