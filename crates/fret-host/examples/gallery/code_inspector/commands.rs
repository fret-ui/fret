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
            if self.command(gesture, shift, &mut ui.tree, clipboard, text) {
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
                return view
                    .pointer_down(
                        point,
                        clicks,
                        EditorModifiers::new(extend, toggle, column),
                        time_ns,
                        text,
                    )
                    .needs_repaint;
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
            Release => view.pointer_up(),
            Scroll([x, y]) => view.scroll_by(x.into(), y.into()),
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
                let _ = view.insert_text(&normalize_lf(s), BeforeInputKind::InsertText, now);
            }
            InputApplied => view.ensure_primary_caret_visible(text),
            ToggleComment => {
                let _ = view.toggle_line_comment(now);
            }
            Newline => {
                let _ = view.smart_newline(&" ".repeat(width), now);
            }
            Tab => {
                let spaces = " ".repeat(width);
                let edit = if shift {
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
