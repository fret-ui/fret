use super::*;
use fret_host::{
    ClipboardOffer, ClipboardPayload,
    text_surface::{TextGesture, normalize_lf},
};
use fret_rich_doc::{DecodeLimits, FRET_RICH_DOC_MIME, MarkKind};
use fret_rich_editor::{MarkPresence, RichClipboardOffer, RichKey};

// DecodeLimits is non-exhaustive. Keep both directions on the kernel's defaults.
pub(super) static CLIPBOARD_LIMITS: std::sync::LazyLock<DecodeLimits> =
    std::sync::LazyLock::new(DecodeLimits::default);

pub(super) fn native_offer(offer: &RichClipboardOffer) -> Result<ClipboardOffer> {
    let mut item = ClipboardOffer::new();
    let text = offer.plain_text();
    if !text.is_empty() {
        item = item.with_text(text);
    }
    if let Some(html) = offer.html().filter(|s| !s.is_empty()) {
        item = item.with_html(html);
    }
    if let Some(bytes) = offer.rich_json() {
        item = item.with_binary(FRET_RICH_DOC_MIME, bytes)?;
    }
    Ok(item)
}
pub(super) fn decode(payload: ClipboardPayload) -> Option<RichClipboardOffer> {
    Some(match payload {
        ClipboardPayload::Binary { mime, bytes } if mime == FRET_RICH_DOC_MIME => {
            RichClipboardOffer::default().with_rich_json(bytes)
        }
        ClipboardPayload::Html(html) => RichClipboardOffer::default().with_html(html),
        ClipboardPayload::Text(text) => RichClipboardOffer::new(normalize_lf(&text)),
        _ => return None,
    })
}
fn hit(r: Rect, [x, y]: [f32; 2]) -> bool {
    (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y)
}
impl Workbench {
    fn copy(&mut self, clipboard: &mut ClipboardService, cut: bool) -> Result<()> {
        if let Some(offer) = self.view.copy_selection_with_limits(*CLIPBOARD_LIMITS)? {
            clipboard.write_offer(&native_offer(&offer)?)?;
            if cut {
                self.view.delete_selection()?;
            }
        }
        Ok(())
    }
    fn paste(&mut self, clipboard: &mut ClipboardService) -> Result<()> {
        for mime in [FRET_RICH_DOC_MIME, "text/html", "text/plain"] {
            if let Ok(payload) = clipboard.read_preferred(&[mime], CLIPBOARD_LIMITS.max_bytes)
                && let Some(item) = decode(payload)
            {
                match self.view.paste_clipboard(&item, *CLIPBOARD_LIMITS) {
                    Ok(fret_rich_editor::ClipboardPasteSource::Empty)
                    | Err(fret_rich_doc::DocError::Clipboard) => continue,
                    result => {
                        result?;
                        return Ok(());
                    }
                }
            }
        }
        Err("No usable clipboard content".into())
    }
    pub(super) fn action(&mut self, action: &str, clipboard: &mut ClipboardService) -> Result<()> {
        let v = &mut self.view;
        match action {
            "document.theme" => {
                self.palette = (self.palette + 1) % 3;
                let theme = match self.palette {
                    0 => RichEditorTheme::light(),
                    1 => RichEditorTheme::dark(),
                    _ => RichEditorTheme::high_contrast(),
                };
                self.cards.set_theme(&theme);
                v.set_theme(theme);
            }
            "document.home" => v.jump_to_row(0),
            "document.end" => v.set_scroll(v.scroll_limit()),
            "document.section" | "document.source" => {
                if self.outline_rev != v.state().revision() {
                    (self.sections, self.sources) = document::outline(v.state());
                    self.outline_rev = v.state().revision();
                }
                let current = v
                    .reading_anchor()
                    .and_then(|(id, _)| v.state().visible_subtree_rows(id).ok())
                    .map_or(0, |r| r.start);
                let targets = if action == "document.source" {
                    &self.sources
                } else {
                    &self.sections
                };
                let rows = targets
                    .iter()
                    .filter_map(|&id| v.state().visible_subtree_rows(id).ok())
                    .filter(|r| !r.is_empty())
                    .map(|r| r.start);
                let row = rows.min_by_key(|&row| (row <= current, row)).unwrap_or(0);
                v.jump_to_row(row);
            }
            "document.stream" => self.begin_stream()?,
            "document.direction" => {
                self.rtl = !self.rtl;
                v.set_direction(if self.rtl {
                    TextDirection::Rtl
                } else {
                    TextDirection::Auto
                });
            }
            "document.undo" => {
                v.undo()?;
            }
            "document.redo" => {
                v.redo()?;
            }
            "document.copy" => self.copy(clipboard, false)?,
            "document.paste" => self.paste(clipboard)?,
            _ => (),
        }
        Ok(())
    }
    pub(super) fn press(
        &mut self,
        point: [f32; 2],
        clicks: u8,
        extend: bool,
        clipboard: &mut ClipboardService,
    ) -> Result<()> {
        let v = &mut self.view;
        self.selecting = false;
        use fret_core::semantics::{SemanticsActions, SemanticsRole};
        if self
            .painted_chrome
            .iter()
            .any(|item| item.node.role == SemanticsRole::Menu && hit(item.bounds, point))
        {
            if let Some(item) = self
                .painted_chrome
                .iter()
                .find(|item| item.node.role == SemanticsRole::MenuItem && hit(item.bounds, point))
            {
                v.apply_companion_sub_action(
                    item.block_id,
                    item.sub_id,
                    SemanticsActions::ACTIVATE,
                )?;
            }
            return Ok(());
        }
        if let Some(painted) = self
            .painted_chrome
            .iter()
            .find(|item| item.node.role == SemanticsRole::Toolbar && hit(item.bounds, point))
        {
            let Some(bar) = v
                .selection_toolbar()
                .filter(|bar| bar.anchor_rect == painted.bounds)
            else {
                return Ok(());
            };
            let Some(index) = bar.button_at(point) else {
                return Ok(());
            };
            let mark = match index {
                0 => MarkKind::Bold,
                1 => MarkKind::Italic,
                2 => MarkKind::Underline,
                3 => MarkKind::Strike,
                4 => MarkKind::Code,
                5 if bar.link == MarkPresence::All => MarkKind::Link(String::new()),
                5 => {
                    let ClipboardPayload::Text(candidate) =
                        clipboard.read_preferred(&["text/plain"], 4096)?
                    else {
                        return Err("Copy a web address before adding a link".into());
                    };
                    let url = candidate.trim();
                    if !url.starts_with("https://") && !url.starts_with("http://") {
                        return Err("Copy a web address before adding a link".into());
                    }
                    MarkKind::Link(url.to_owned())
                }
                _ => return Ok(()),
            };
            v.toggle_mark(mark)?;
            return Ok(());
        }
        if let Some(h) = v.drag_handle()
            && h.contains(point)
            && v.begin_block_drag(h.block_id, point)
        {
            return Ok(());
        }
        if let Some((id, _)) = v.query().host_blocks().find(|(_, r)| hit(*r, point)) {
            self.cards.toggle(id);
            return Ok(());
        }
        if extend {
            v.drag(point)?;
            self.selecting = true;
        } else {
            let rev = v.state().revision();
            v.click(point, clicks >= 2)?;
            self.selecting = clicks < 2 && v.state().revision() == rev;
        }
        Ok(())
    }
    pub(super) fn dispatch(
        &mut self,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Result<bool> {
        use TextGesture::*;
        let mut changed = false;
        for published in ui.take_published_actions() {
            if let UiAction::Trigger { action, .. } = published.action
                && let Some(name) = ui.store.action_interner().resolve(action)
            {
                self.action(name, clipboard)?;
                changed = true;
            }
        }
        let Some(event) = event else {
            return Ok(changed);
        };
        let Some(gesture) = self.bridge.route(ui, event, response, &mut self.view) else {
            return Ok(changed);
        };
        let shift = matches!(event, InputEvent::KeyDown { stroke, .. } if stroke.modifiers.shift);
        let v = &mut self.view;
        match gesture {
            Press {
                point,
                clicks,
                extend,
                ..
            } => self.press(point, clicks, extend, clipboard)?,
            Motion { point, .. } => {
                if v.block_drag().is_some() {
                    v.update_block_drag(point);
                } else if self.selecting {
                    v.drag(point)?;
                } else {
                    let old = v.drag_handle();
                    return Ok(changed || v.hover_block_at(point) != old);
                }
            }
            Release => {
                self.selecting = false;
                if v.block_drag().is_some() {
                    v.finish_block_drag()?;
                }
            }
            Cancel => {
                self.selecting = false;
                v.cancel_block_drag();
            }
            Escape if v.slash_menu().is_none() && v.block_drag().is_none() && !v.is_composing() => {
                // The bridge reclaims Tab on the next press or editing key.
                self.bridge.release_tab(&mut ui.tree, true);
            }
            Scroll(delta) => {
                let before = v.scroll_y();
                v.scroll_by(delta[1].into());
                self.bridge.finish_wheel(
                    ui,
                    event,
                    response,
                    delta,
                    (0., before),
                    (0., v.scroll_y()),
                );
            }
            Page(down) => v.scroll_by(f64::from(self.bounds.height) * if down { 1. } else { -1. }),
            Copy | Cut => self.copy(clipboard, matches!(gesture, Cut))?,
            Paste => self.paste(clipboard)?,
            Undo => {
                v.undo()?;
            }
            Redo => {
                v.redo()?;
            }
            Type(s) => v.type_text(&normalize_lf(s))?,
            InputApplied => (),
            SelectAll => v.select_all()?,
            _ => {
                let key = match gesture {
                    Backspace => RichKey::Backspace,
                    Delete => RichKey::Delete,
                    Newline => RichKey::Enter,
                    Tab | BackTab => RichKey::Tab,
                    Escape => RichKey::Escape,
                    Horizontal(right) => {
                        if right {
                            RichKey::Right
                        } else {
                            RichKey::Left
                        }
                    }
                    Vertical(dy) => {
                        if dy > 0 {
                            RichKey::Down
                        } else {
                            RichKey::Up
                        }
                    }
                    LineEdge(end) => {
                        if end {
                            RichKey::End
                        } else {
                            RichKey::Home
                        }
                    }
                    _ => return Ok(changed),
                };
                v.key(key, shift || matches!(gesture, BackTab), text)?;
            }
        }
        Ok(true)
    }
}
