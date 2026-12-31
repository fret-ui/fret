//! CPU-only replay through the same mounted chrome and overlay as the native window.
use super::*;
use fret_core::layout::ViewportMetrics;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_host::ClipboardPayload;
use fret_render::{DamageRegion, UiSurface};
use fret_rich_doc::{Block, BlockKind, DocPoint, FRET_RICH_DOC_MIME, Step};
use fret_rich_editor::{ClipboardPasteSource, RichKey};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn mount() -> Result<(Workbench, HostedSurface, TextLayoutCache)> {
    let (mut app, mut ui, mut text) = Workbench::new()?;
    let now = Instant::now();
    for epoch in 1..=3 {
        step(&mut app, &mut ui, &mut text, now, epoch)?;
    }
    Ok((app, ui, text))
}
fn step(
    app: &mut Workbench,
    ui: &mut HostedSurface,
    text: &mut TextLayoutCache,
    now: Instant,
    epoch: u64,
) -> Result<()> {
    let surface = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.,
    };
    let input = SurfaceFrameInput::new(
        ui.root,
        ViewportMetrics::new(surface.logical_size().into()),
        1.,
        1. / 60.,
    )
    .for_surface(surface)
    .with_frame_epoch(epoch);
    ui.tree.admit_anim_frame_requests(ui.root);
    ui.step_with_app_at(
        SurfaceId::ROOT,
        input,
        now + Duration::from_millis(epoch * 16),
        text,
        app,
    )?;
    Ok(())
}
fn pixels() -> Result<Vec<u8>> {
    let (app, ui, text) = mount()?;
    assert!(app.view.mounted_code_slots() > 0 && !app.semantics.is_empty());
    render(&ui, &text)
}
fn render(ui: &HostedSurface, text: &TextLayoutCache) -> Result<Vec<u8>> {
    let list = ui.draw_list();
    assert!(list.is_balanced() && !list.glyphs().is_empty());
    let [width, height] = SIZE;
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    CpuUiRenderer::default().render(
        list,
        CpuTarget {
            pixels: &mut pixels,
            width,
            height,
            stride,
            format: CpuPixelFormat::Rgba8Srgb,
            scale_factor: 1.,
        },
        DamageRegion::FULL,
        text,
    )?;
    Ok(pixels)
}
pub fn capture(path: &Path) -> Result<()> {
    save_png(path, &pixels()?)
}
fn save_png(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path)?),
        SIZE[0],
        SIZE[1],
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(())
}
fn author(view: &mut RichEditorView, bounds: Rect, text: &mut TextLayoutCache) -> Result<()> {
    view.set_focused(true);
    let root = ParentId::Root;
    let rich = view.state().child(root, 1).unwrap();
    let body = view.state().block_by_id(rich)?;
    let original = body.inline().unwrap().clone();
    view.set_selection(DocPoint::new(rich, 0), DocPoint::new(rich, body.end()))?;
    let item = input::native_offer(&view.copy_selection()?.unwrap())?;
    assert!(item.html().is_some() && item.text().is_some());
    let (mime, bytes) = item.binary().unwrap();
    assert_eq!(mime, FRET_RICH_DOC_MIME);
    let paste = input::decode(ClipboardPayload::Binary {
        mime: mime.into(),
        bytes: bytes.into(),
    })
    .unwrap();
    view.apply(Step::InsertBlock(root, 1, Box::<Block>::default()))?;
    let target = view.state().child(root, 1).unwrap();
    let point = DocPoint::new(target, 0);
    view.set_selection(point, point)?;
    assert_eq!(
        view.paste_clipboard(&paste, Default::default())?,
        ClipboardPasteSource::RichJson
    );
    assert_eq!(view.state().block_by_id(target)?.inline(), Some(&original));
    assert!(view.undo()?);
    view.set_selection(point, point)?;
    view.type_text("#")?;
    view.type_text(" ")?;
    assert_eq!(
        view.state().block_by_id(target)?.kind(),
        &BlockKind::Heading { level: 1 }
    );
    assert!(view.undo()? && view.redo()? && view.undo()?);
    view.set_selection(point, DocPoint::new(target, 2))?;
    view.insert_text("")?;
    view.type_text("/")?;
    view.type_text("head")?;
    assert!(view.slash_menu().is_some());
    view.key(RichKey::Down, false, text)?;
    view.key(RichKey::Enter, false, text)?;
    assert_eq!(
        view.state().block_by_id(target)?.kind(),
        &BlockKind::Heading { level: 2 }
    );
    view.jump_to_row(0);
    view.prepare_frame(bounds, text);
    let r = view.query().block_rect(target).unwrap();
    let handle = view.hover_block_at([r.x + 10., r.y + 2.]).unwrap();
    assert!(view.begin_block_drag(target, [handle.handle_rect.x, r.y + 2.]));
    let to = view.query().block_rect(rich).unwrap();
    assert!(
        view.update_block_drag([to.x + 12., to.y + to.height - 1.])
            .is_some()
    );
    assert!(view.finish_block_drag()?);
    assert_eq!(view.state().child(root, 2), Some(target));
    assert!(view.undo()?);
    assert_eq!(view.state().child(root, 1), Some(target));
    assert!(view.redo()?);
    view.apply(Step::DeleteBlock(target))?;
    Ok(())
}
pub fn headless() -> Result<()> {
    let (mut app, _ui, mut text) = mount()?;
    let bounds = app.bounds;
    let blocks = app.view.state().total_blocks();
    let rows = app.view.state().visible_row_count();
    assert_eq!((blocks, app.sources.len()), (10_000, 50));
    assert!(rows < blocks);
    let mut companion = app.semantics.len();
    let (card, rect) = app.view.query().host_blocks().next().unwrap();
    assert_eq!(rect.height, 80.);
    let stale = app.view.request_height(card).unwrap();
    app.cards.toggle(card);
    app.prepare(bounds, &mut text, true);
    assert!(!app.view.accept_height(stale.with_height(88.)));
    assert_eq!(app.view.query().block_rect(card).unwrap().height, 112.);
    companion = companion.max(app.semantics.len());
    let mut peak = 0;
    for i in 0..app.sources.len() {
        let id = app.sources[i];
        let row = app.view.state().visible_subtree_rows(id)?.start;
        app.view.jump_to_row(row);
        app.prepare(bounds, &mut text, true);
        let source = app.view.mounted(id).unwrap();
        assert_eq!(
            source.grammar().id(),
            if i % 2 == 0 { "rust" } else { "fret" }
        );
        assert!(source.syntax_pass().unwrap().iter_spans().next().is_some());
        assert!(app.view.mounted_code_slots() <= 16);
        peak = peak.max(app.view.mounted_code_slots());
        assert!(!app.semantics.is_empty() && app.semantics.len() <= SEMANTIC_LIMIT);
        companion = companion.max(app.semantics.len());
    }
    assert_eq!(peak, 16);
    assert!(app.view.mounted(app.sources[0]).is_none());
    author(&mut app.view, bounds, &mut text)?;
    let start = app.view.state().child_count(ParentId::Root)?;
    app.begin_stream()?;
    let open_fence =
        document::BULLETIN.find("```rust").unwrap()..document::BULLETIN.rfind("```").unwrap();
    let mut preview_lengths = Vec::new();
    while app.stream.is_some() {
        app.advance()?;
        app.prepare(bounds, &mut text, true);
        companion = companion.max(app.semantics.len());
        assert!(app.view.mounted_code_slots() <= 16);
        let doc = app.view.state();
        if let Some(StreamState::Sending(at)) = app.stream
            && open_fence.contains(&at)
            && let Some(id) = doc.child(ParentId::Root, doc.child_count(ParentId::Root)? - 1)
            && let Some(editor) = app.view.mounted(id)
        {
            preview_lengths.push(editor.rope().len_bytes());
        }
    }
    assert!(companion <= SEMANTIC_LIMIT);
    assert!(preview_lengths.windows(2).any(|w| w[0] > 0 && w[0] < w[1]));
    assert!(document::converged(app.view.state(), start));
    println!(
        "{}",
        serde_json::json!({
            "total_blocks": blocks,
            "visible_rows": rows,
            "code_blocks": app.sources.len(),
            "max_mounted_code_slots": peak,
            "max_companion_a11y_nodes": companion,
            "stream_converged": true,
            "authoring": "ok",
            "height_backfill": "ok",
        })
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, input::PointerPhase};
    use fret_host::HostWindowId;
    fn dispatch(
        app: &mut Workbench,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
        clipboard: &mut ClipboardService,
        event: InputEvent,
    ) {
        app.intercept_input_for_device(SurfaceId::ROOT, ui, InputDeviceId::DEFAULT, &event);
        let mut response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
        );
        ui.settle_input_with_app(
            app,
            clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            text,
        );
        app.sync_custom_ime(SurfaceId::ROOT, ui, text);
    }
    fn key(key: KeyCode, modifiers: Modifiers) -> InputEvent {
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, modifiers),
            repeat: false,
        }
    }
    fn focus_editor(app: &mut Workbench, ui: &mut HostedSurface, text: &mut TextLayoutCache) {
        ui.tree.set_focus(Some(app.bridge.node()));
        app.sync_custom_ime(SurfaceId::ROOT, ui, text);
        assert!(app.view.is_focused());
    }
    #[test]
    fn feedback_and_ime_share_one_syntax_budget_per_epoch() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let block = Block::new(
            BlockKind::CodeBlock {
                language: "rust".into(),
            },
            &"let item = 1;\n".repeat(520),
        );
        app.view
            .apply(Step::InsertBlock(ParentId::Root, 0, Box::new(block)))?;
        let id = app.view.state().child(ParentId::Root, 0).unwrap();
        app.view.jump_to_row(0);
        app.refresh(&mut ui);
        let now = Instant::now();
        let mut scanned = 0;
        for epoch in 4..=10 {
            step(&mut app, &mut ui, &mut text, now, epoch)?;
            assert_eq!(app.syntax_epoch, Some(epoch));
            let next = app.view.mounted(id).unwrap().syntax_lines_scanned();
            assert!((1..=128).contains(&(next - scanned)));
            scanned = next;
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            assert_eq!(
                app.view.mounted(id).unwrap().syntax_lines_scanned(),
                scanned
            );
            if !app.view.has_pending_syntax_work() {
                break;
            }
            assert!(ui.tree.has_anim_frame_request_for(app.bridge.node()));
        }
        assert!(!app.view.has_pending_syntax_work());
        assert!(app.view.mounted(id).unwrap().syntax_pass().is_some());
        Ok(())
    }
    #[test]
    fn notebook_contract() -> Result<()> {
        headless()
    }
    #[test]
    fn toolbar_and_card_dispatch() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let mut clipboard = ClipboardService::default();
        let (id, rect) = app.view.query().host_blocks().next().unwrap();
        let cell = app.view.state().row_at_visible_index(5).unwrap();
        let first = app.view.state().child(ParentId::Block(cell), 0).unwrap();
        let left = app.view.query().table_cell_rect(first).unwrap().x;
        for name in [
            "card",
            "rtl_btn",
            "theme_btn",
            "source_btn",
            "end_btn",
            "home_btn",
            "section_btn",
            "stream_btn",
        ] {
            let r = if name == "card" {
                rect
            } else {
                let node = app
                    .chrome
                    .named_node(name)
                    .or_else(|| ui.tree.find_by_key(ui.root, name))
                    .ok_or_else(|| format!("missing {name}"))?;
                ui.tree.visual_bounds(node).unwrap()
            };
            let point = [r.x + r.width * 0.5, r.y + r.height * 0.5];
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                let event = phase.at(PointerId::Mouse, point);
                dispatch(&mut app, &mut ui, &mut text, &mut clipboard, event);
            }
            app.prepare(app.bounds, &mut text, true);
            match name {
                "card" => assert_eq!(app.view.query().block_rect(id).unwrap().height, 112.),
                "rtl_btn" => {
                    assert!(app.rtl && app.view.query().table_cell_rect(first).unwrap().x > left)
                }
                "theme_btn" => assert_eq!(app.palette, 1),
                "source_btn" => assert_eq!(app.view.reading_anchor().unwrap().0, app.sources[0]),
                "end_btn" => assert!(app.view.scroll_y() > 0.99 * app.view.scroll_limit()),
                "home_btn" => assert_eq!(app.view.scroll_y(), 0.),
                "section_btn" => assert!(app.view.scroll_y() > f64::from(app.bounds.height)),
                "stream_btn" => assert!(app.view.is_streaming_markdown()),
                _ => unreachable!(),
            }
        }
        Ok(())
    }
    #[test]
    fn toolbar_overrides_partial_links_and_unlinks_mixed_destinations() -> Result<()> {
        use fret_rich_editor::MarkPresence;
        let (mut app, mut ui, mut text) = mount()?;
        let now = Instant::now();
        let mut epoch = 4;
        focus_editor(&mut app, &mut ui, &mut text);
        let id = app.view.state().editable_at(0).unwrap().id();
        let mut click = |app: &mut Workbench, start, end, url: &str| -> Result<()> {
            app.view
                .set_selection(DocPoint::new(id, start), DocPoint::new(id, end))?;
            app.refresh(&mut ui);
            step(app, &mut ui, &mut text, now, epoch)?;
            epoch += 1;
            let r = app.view.selection_toolbar().unwrap().anchor_rect;
            let mut clipboard = ClipboardService::with_local_offers();
            clipboard.write_offer(&fret_host::ClipboardOffer::new().with_text(url))?;
            app.press([r.x + r.width - 20., r.y + 15.], 1, false, &mut clipboard)
        };
        click(&mut app, 0, 3, "https://old.example")?;
        assert!(click(&mut app, 0, 7, "invalid").is_err());
        click(&mut app, 0, 7, " https://new.example ")?;
        let bar = app.view.selection_toolbar().unwrap();
        assert_eq!(bar.link, MarkPresence::All);
        assert_eq!(bar.link_url.as_deref(), Some("https://new.example"));
        click(&mut app, 7, 14, "http://other.example")?;
        click(&mut app, 0, 14, "invalid")?;
        assert_eq!(
            app.view.selection_toolbar().unwrap().link,
            MarkPresence::None
        );
        Ok(())
    }
    #[test]
    fn portable_clipboard_fallbacks() -> Result<()> {
        let (mut app, _, _) = mount()?;
        for (payload, expected) in [
            (
                ClipboardPayload::Html("<b>Reef</b>".into()),
                ClipboardPasteSource::Html,
            ),
            (
                ClipboardPayload::Text("Inlet".into()),
                ClipboardPasteSource::PlainText,
            ),
        ] {
            let item = input::decode(payload).unwrap();
            assert_eq!(
                app.view.paste_clipboard(&item, Default::default())?,
                expected
            );
            assert!(app.view.undo()?);
        }
        Ok(())
    }
    #[test]
    fn shell_and_metric_card_follow_the_same_palette() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let now = Instant::now();
        let mut clipboard = ClipboardService::with_local_offers();
        for (i, theme) in [
            RichEditorTheme::dark(),
            RichEditorTheme::high_contrast(),
            RichEditorTheme::light(),
        ]
        .into_iter()
        .enumerate()
        {
            app.action("document.theme", &mut clipboard)?;
            app.refresh(&mut ui);
            step(&mut app, &mut ui, &mut text, now, i as u64 + 4)?;
            let data = render(&ui, &text)?;
            let sample = |x: usize, y: usize| {
                let at = (y * SIZE[0] as usize + x) * 4;
                fret_render::Color::from_srgb8(data[at], data[at + 1], data[at + 2], data[at + 3])
            };
            let (_, r) = app.view.query().host_blocks().next().unwrap();
            assert_eq!(app.bounds.width, 760. - 48.);
            assert_eq!(sample(5, 5), theme.surface);
            assert_eq!(sample(5, r.y as usize), theme.surface);
            assert_eq!(sample(r.x as usize + 8, r.y as usize + 8), theme.code_card);
            assert_eq!(sample(r.x as usize + 310, r.y as usize + 40), theme.accent);
            if let Some(dir) = std::env::var_os("FRET_RICH_EDITOR_DUMP_PNG_DIR") {
                save_png(
                    &Path::new(&dir).join(format!("notebook-{}.png", app.palette)),
                    &data,
                )?;
            }
        }
        Ok(())
    }
    #[test]
    fn cpu_showcase() -> Result<()> {
        let data = pixels()?;
        assert_eq!(data.len(), 1280 * 800 * 4);
        assert!(data.as_chunks::<4>().0.iter().any(|p| p != &data[..4]));
        Ok(())
    }
    #[test]
    fn rich_clipboard_limits_and_atomic_blocks() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        focus_editor(&mut app, &mut ui, &mut text);
        let limits = *input::CLIPBOARD_LIMITS;
        assert_eq!(
            (limits.max_bytes, limits.max_blocks, limits.max_depth),
            (4 * 1024 * 1024, 10_000, 16)
        );
        let primary = ui.tree.shortcut_platform().primary_modifiers();
        let mut clipboard = ClipboardService::with_local_offers();
        let shortcut = |app: &mut Workbench,
                        ui: &mut HostedSurface,
                        text: &mut TextLayoutCache,
                        clipboard: &mut ClipboardService,
                        letter: &str| {
            dispatch(
                app,
                ui,
                text,
                clipboard,
                key(KeyCode::Character(letter.into()), primary),
            );
        };
        let original = app.view.state().export_blocks();
        shortcut(&mut app, &mut ui, &mut text, &mut clipboard, "a");
        shortcut(&mut app, &mut ui, &mut text, &mut clipboard, "x");
        assert_eq!(app.view.state().export_blocks(), [Block::default()]);
        shortcut(&mut app, &mut ui, &mut text, &mut clipboard, "v");
        assert_eq!(app.view.state().total_blocks(), 10_000);
        assert!(app.view.state().export_blocks() == original);
        let verify_outline = |app: &mut Workbench,
                              text: &mut TextLayoutCache,
                              clipboard: &mut ClipboardService|
         -> Result<()> {
            let (sections, sources) = document::outline(app.view.state());
            for (action, target) in [
                ("document.section", sections[1]),
                ("document.source", sources[0]),
            ] {
                app.action("document.home", clipboard)?;
                app.prepare(app.bounds, text, true);
                app.action(action, clipboard)?;
                app.prepare(app.bounds, text, true);
                assert_eq!(app.view.reading_anchor().unwrap().0, target);
            }
            Ok(())
        };
        verify_outline(&mut app, &mut text, &mut clipboard)?;
        for undo in [true, false] {
            for _ in 0..2 {
                assert!(if undo {
                    app.view.undo()?
                } else {
                    app.view.redo()?
                });
                if app.view.state().total_blocks() == 1 {
                    assert_eq!(app.view.state().export_blocks(), [Block::default()]);
                    app.action("document.source", &mut clipboard)?;
                    assert!(app.sources.is_empty() && app.sections.is_empty());
                } else {
                    assert!(app.view.state().export_blocks() == original);
                    verify_outline(&mut app, &mut text, &mut clipboard)?;
                }
            }
        }
        app.begin_stream()?;
        while app.stream.is_some() {
            app.advance()?;
        }
        assert_eq!(app.view.state().total_blocks(), 10_015);
        for oversized in [false, true] {
            if oversized {
                let huge = Block::new(BlockKind::Paragraph, &"x".repeat(limits.max_bytes));
                app.view
                    .apply(Step::InsertBlock(ParentId::Root, 0, Box::new(huge)))?;
                let id = app.view.state().child(ParentId::Root, 0).unwrap();
                app.view
                    .set_selection(DocPoint::new(id, 0), DocPoint::new(id, limits.max_bytes))?;
            } else {
                shortcut(&mut app, &mut ui, &mut text, &mut clipboard, "a");
            }
            clipboard.write_offer(&fret_host::ClipboardOffer::new().with_text("sentinel"))?;
            let before = (app.view.state().revision(), app.view.selection());
            for letter in ["c", "x"] {
                shortcut(&mut app, &mut ui, &mut text, &mut clipboard, letter);
                assert_eq!((app.view.state().revision(), app.view.selection()), before);
                assert_eq!(
                    clipboard.read_preferred(&["text/plain"], 100)?,
                    ClipboardPayload::Text("sentinel".into())
                );
            }
            if oversized {
                assert!(app.view.undo()?);
            }
        }
        for kind in [
            BlockKind::Divider,
            BlockKind::CustomHostBlock {
                kind: "metric-card".into(),
                payload: vec![42],
            },
        ] {
            let block = Block::new(kind, "");
            app.view.apply(Step::InsertBlock(
                ParentId::Root,
                0,
                Box::new(block.clone()),
            ))?;
            let id = app.view.state().child(ParentId::Root, 0).unwrap();
            app.view.set_selection(
                DocPoint::new(id, 0),
                DocPoint::new(id, app.view.state().block_by_id(id)?.end()),
            )?;
            let offer = app.view.copy_selection()?.unwrap();
            assert!(input::native_offer(&offer)?.text().is_none());
            for letter in ["c", "x"] {
                clipboard.write_offer(&fret_host::ClipboardOffer::new().with_text("sentinel"))?;
                shortcut(&mut app, &mut ui, &mut text, &mut clipboard, letter);
                let ClipboardPayload::Binary { bytes, .. } =
                    clipboard.read_preferred(&[FRET_RICH_DOC_MIME], limits.max_bytes)?
                else {
                    panic!()
                };
                assert_eq!(
                    fret_rich_doc::DocSlice::decode(&bytes, limits)?.as_blocks(),
                    Some(std::slice::from_ref(&block))
                );
                assert_eq!(app.view.state().block_by_id(id).is_ok(), letter == "c");
            }
        }
        Ok(())
    }
    #[test]
    fn primary_up_commits_drag_but_capture_cancellation_discards_it() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let mut clipboard = ClipboardService::default();
        let id = PointerId::Mouse;
        let first = app.view.state().child(ParentId::Root, 0).unwrap();
        let second = app.view.state().child(ParentId::Root, 1).unwrap();
        let source = app.view.query().block_rect(first).unwrap();
        let dest = app.view.query().block_rect(second).unwrap();
        let point = [dest.x + 16., dest.y + dest.height - 1.];
        let rev = app.view.state().revision();
        for end in [
            InputEvent::PointerCancel { id },
            key(KeyCode::Escape, Default::default()),
            InputEvent::PointerUp {
                id,
                point,
                button: PointerButton::Primary,
            },
        ] {
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerMove {
                    id,
                    delta: [0.; 2],
                    point: [source.x + 15., source.y + 4.],
                },
            );
            let handle = app.view.drag_handle().unwrap().handle_rect;
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerDown {
                    id,
                    point: [handle.x + 6., handle.y + 5.],
                    button: PointerButton::Primary,
                },
            );
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerMove {
                    id,
                    delta: [0.; 2],
                    point,
                },
            );
            assert!(app.view.block_drag().unwrap().target.is_some());
            let commit = matches!(end, InputEvent::PointerUp { .. });
            let escape = matches!(end, InputEvent::KeyDown { .. });
            dispatch(&mut app, &mut ui, &mut text, &mut clipboard, end);
            assert!(app.view.block_drag().is_none() && !app.selecting);
            if escape {
                // The physical button is still down after cancelling with Escape.
                dispatch(
                    &mut app,
                    &mut ui,
                    &mut text,
                    &mut clipboard,
                    InputEvent::PointerUp {
                        id,
                        point,
                        button: PointerButton::Primary,
                    },
                );
            }
            assert_eq!(app.view.state().revision() != rev, commit);
            assert_eq!(
                app.view.state().child(ParentId::Root, usize::from(commit)),
                Some(first)
            );
        }
        Ok(())
    }
    #[test]
    fn idle_escape_releases_tab_in_both_directions() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let mut clipboard = ClipboardService::default();
        for shift in [false, true] {
            focus_editor(&mut app, &mut ui, &mut text);
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                key(KeyCode::Escape, Default::default()),
            );
            assert!(app.view.is_focused());
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                key(
                    KeyCode::Tab,
                    Modifiers {
                        shift,
                        ..Default::default()
                    },
                ),
            );
            let focused = ui
                .tree
                .focused_for_seat(fret_core::SeatId::PRIMARY)
                .unwrap();
            assert_ne!(focused, app.bridge.node());
            assert!(ui.tree.visual_bounds(focused).unwrap().y < app.bounds.y);
            assert!(!app.view.is_focused());
        }
        Ok(())
    }
    #[test]
    fn streaming_does_not_scroll_the_preedit_caret_offscreen() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        focus_editor(&mut app, &mut ui, &mut text);
        app.begin_stream()?;
        let stamp = app.view.input_status().stamp();
        app.custom_text_input(
            SurfaceId::ROOT,
            &mut ui,
            app.bridge.node(),
            TextInputRequest::SetMarkedText {
                expected_target: stamp.target,
                expected_content: stamp.content,
                expected_composition: stamp.composition,
                replace_range_utf16: None,
                text: "edit".into(),
                relative_selection_utf16: [4, 4],
                clauses: vec![],
            },
        )?;
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let y = app.view.scroll_y();
        assert!(y < app.view.scroll_limit());
        while matches!(app.stream, Some(StreamState::Sending(_))) {
            app.advance()?;
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            assert!(app.view.is_composing());
            assert_eq!(app.view.scroll_y(), y);
            let caret = app.view.query().caret_rect().unwrap();
            assert!(caret.intersection(app.bounds).is_some());
        }
        Ok(())
    }
    #[test]
    fn deferred_finish_preserves_conflicting_ime_commit_and_allows_restart() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        focus_editor(&mut app, &mut ui, &mut text);
        let node = app.bridge.node();
        let start = app.view.state().child_count(ParentId::Root)?;
        app.begin_stream()?;
        for _ in 0..8 {
            app.advance()?;
        }
        let id = app.view.state().child(ParentId::Root, start).unwrap();
        let p = DocPoint::new(id, 0);
        app.view.set_selection(p, p)?;
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let stamp = app.view.input_status().stamp();
        app.custom_text_input(
            SurfaceId::ROOT,
            &mut ui,
            node,
            TextInputRequest::SetMarkedText {
                expected_target: stamp.target,
                expected_content: stamp.content,
                expected_composition: stamp.composition,
                replace_range_utf16: None,
                text: "edit".into(),
                relative_selection_utf16: [4, 4],
                clauses: vec![],
            },
        )?;
        while matches!(app.stream, Some(StreamState::Sending(_))) {
            app.advance()?;
        }
        assert_eq!(app.stream, Some(StreamState::AwaitingFinish));
        assert!(app.view.is_streaming_markdown());
        app.advance()?;
        app.custom_text_input(
            SurfaceId::ROOT,
            &mut ui,
            node,
            TextInputRequest::CommitComposition {
                expected: app.view.input_status().stamp(),
                text: "edit".into(),
            },
        )?;
        assert!(!app.view.is_streaming_markdown() && app.stream.is_none());
        assert!(app.view.take_stream_error().is_none());
        assert!(app.view.state().block_by_id(id)?.text().starts_with("edit"));
        let restart = app.view.state().child_count(ParentId::Root)?;
        app.begin_stream()?;
        while app.stream.is_some() {
            app.advance()?;
        }
        assert!(document::converged(app.view.state(), restart));
        assert!(app.view.state().block_by_id(id)?.text().starts_with("edit"));
        Ok(())
    }
    #[test]
    fn double_click_and_controls_ignore_pointer_jitter() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let mut clipboard = ClipboardService::default();
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let toggle = app.view.state().child(ParentId::Root, 9).unwrap();
        let task = app.view.state().child(ParentId::Block(toggle), 0).unwrap();
        for block in [app.sections[0], task, toggle] {
            let double = block == app.sections[0];
            if !double {
                app.view
                    .jump_to_row(app.view.state().visible_subtree_rows(block)?.start);
                app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            }
            let r = app.view.query().block_rect(block).unwrap();
            let point = [r.x + if double { 30. } else { 8. }, r.y + 11.];
            let rev = app.view.state().revision();
            if double {
                for event in [
                    InputEvent::PointerDown { id, point, button },
                    InputEvent::PointerUp { id, point, button },
                ] {
                    dispatch(&mut app, &mut ui, &mut text, &mut clipboard, event);
                }
            }
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerDown { id, point, button },
            );
            let selection = app.view.selection().unwrap();
            if double {
                assert_ne!(selection[0], selection[1]);
            } else {
                assert_ne!(app.view.state().revision(), rev);
            }
            assert!(!app.selecting);
            let point = [point[0] + 1., point[1]];
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerMove {
                    id,
                    point,
                    delta: [1., 0.],
                },
            );
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::PointerUp { id, point, button },
            );
            assert_eq!(app.view.selection(), Some(selection));
        }
        Ok(())
    }
    #[test]
    fn accesskit_tracks_companions_and_routes_actions() -> Result<()> {
        use accesskit::{Action, ActionRequest, Role};
        use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
        use fret_host::a11y::{Accessibility, GraftTarget};
        struct Changes;
        impl TreeChangeHandler for Changes {
            fn node_added(&mut self, _: &NodeRef<'_>) {}
            fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
            fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
            fn node_removed(&mut self, _: &NodeRef<'_>) {}
        }
        let (mut app, mut ui, mut text) = mount()?;
        let mut adapter = Accessibility::default();
        adapter.set_active(true);
        let tree_id = ui.accessibility_tree_id();
        let publish = |app: &mut Workbench,
                       ui: &HostedSurface,
                       text: &mut TextLayoutCache,
                       adapter: &mut Accessibility,
                       consumer: &mut Option<Tree>| {
            assert_eq!(app.semantics.len(), app.semantic_nodes.len());
            assert!(app.semantics.len() <= SEMANTIC_LIMIT);
            let order: Vec<_> = app
                .semantics
                .iter()
                .filter(|item| item.parent.is_none())
                .map(|item| app.semantic_nodes[&(item.block_id, item.sub_id)])
                .collect();
            assert_eq!(ui.tree.children(app.semantic_root), order);
            for item in &app.semantics {
                let node = app.semantic_nodes[&(item.block_id, item.sub_id)];
                assert_eq!(ui.tree.visual_bounds(node), Some(item.bounds));
                assert_eq!(ui.tree.hit_mode(node), fret_core::HitMode::None);
            }
            adapter.begin_custom_text_publish(&ui.tree, ui.root, tree_id);
            app.publish_custom_text_a11y(SurfaceId::ROOT, ui, text, adapter);
            adapter.finish_custom_text_publish();
            for update in
                adapter.update(&ui.tree, ui.root, text, GraftTarget { tree_id, scale: 1. })
            {
                if let Some(tree) = consumer {
                    tree.update_and_process_changes(update, &mut Changes);
                } else {
                    *consumer = Some(Tree::new(update, true));
                }
            }
        };
        let mut consumer = None;
        publish(&mut app, &ui, &mut text, &mut adapter, &mut consumer);
        let heading = app.semantic_nodes[&(app.sections[0], 0)];
        let external = adapter.published_id(heading).unwrap();
        assert_eq!(
            consumer
                .as_ref()
                .unwrap()
                .state()
                .node_by_tree_local_id(external, tree_id)
                .unwrap()
                .role(),
            Role::Heading
        );
        focus_editor(&mut app, &mut ui, &mut text);
        let toggle = app.view.state().child(ParentId::Root, 9).unwrap();
        let task = app.view.state().child(ParentId::Block(toggle), 0).unwrap();
        app.view
            .jump_to_row(app.view.state().visible_subtree_rows(toggle)?.start);
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        publish(&mut app, &ui, &mut text, &mut adapter, &mut consumer);
        assert!(ui.tree.kind(heading).is_none());
        assert!(
            consumer
                .as_ref()
                .unwrap()
                .state()
                .node_by_tree_local_id(external, tree_id)
                .is_none()
        );
        for (id, role, action, expected) in [
            (
                task,
                Role::CheckBox,
                Action::Click,
                BlockKind::TaskListItem { checked: false },
            ),
            (
                toggle,
                Role::Button,
                Action::Collapse,
                BlockKind::Toggle { collapsed: true },
            ),
        ] {
            let node = app.semantic_nodes[&(id, 0)];
            let target_node = adapter.published_id(node).unwrap();
            let published = consumer
                .as_ref()
                .unwrap()
                .state()
                .node_by_tree_local_id(target_node, tree_id)
                .unwrap();
            assert_eq!(published.role(), role);
            assert!(published.data().supports_action(action));
            assert!(ui.accessibility_action(
                SurfaceId::ROOT,
                &mut app,
                &adapter,
                ActionRequest {
                    action,
                    target_node,
                    target_tree: tree_id,
                    data: None
                }
            ));
            assert_eq!(app.view.state().block_by_id(id)?.kind(), &expected);
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            publish(&mut app, &ui, &mut text, &mut adapter, &mut consumer);
            assert_eq!(adapter.published_id(node), Some(target_node));
        }
        assert!(!app.semantic_nodes.contains_key(&(task, 0)));
        app.view
            .apply(Step::InsertBlock(ParentId::Root, 0, Box::default()))?;
        let p = DocPoint::new(app.view.state().child(ParentId::Root, 0).unwrap(), 0);
        app.view.set_selection(p, p)?;
        app.view.jump_to_row(0);
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let mut clipboard = ClipboardService::default();
        let mut old = None;
        for (keys, label) in [("/", "Paragraph"), ("div", "Divider")] {
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::TextCommit(keys.into()),
            );
            publish(&mut app, &ui, &mut text, &mut adapter, &mut consumer);
            let menu = app.semantic_nodes[&(p.block(), u32::MAX)];
            let first = ui.tree.children(menu)[0];
            let external = adapter.published_id(first).unwrap();
            let state = consumer.as_ref().unwrap().state();
            let item = state.node_by_tree_local_id(external, tree_id).unwrap();
            assert_eq!(item.role(), Role::MenuItem);
            assert_eq!(item.data().label(), Some(label));
            if let Some((retired, target_node)) = old {
                assert_ne!(first, retired);
                assert!(ui.tree.kind(retired).is_none());
                assert!(state.node_by_tree_local_id(target_node, tree_id).is_none());
                let revision = app.view.state().revision();
                assert!(!ui.accessibility_action(
                    SurfaceId::ROOT,
                    &mut app,
                    &adapter,
                    ActionRequest {
                        action: Action::Click,
                        target_node,
                        target_tree: tree_id,
                        data: None,
                    }
                ));
                assert_eq!(app.view.state().revision(), revision);
                assert_eq!(app.view.state().block_by_id(p.block())?.text(), "/div");
                assert_eq!(
                    app.view.state().block_by_id(p.block())?.kind(),
                    &BlockKind::Paragraph
                );
            }
            old = Some((first, external));
        }
        app.view.set_selection(p, DocPoint::new(p.block(), 4))?;
        for keys in ["/", "head"] {
            dispatch(
                &mut app,
                &mut ui,
                &mut text,
                &mut clipboard,
                InputEvent::TextCommit(keys.into()),
            );
        }
        publish(&mut app, &ui, &mut text, &mut adapter, &mut consumer);
        let menu = app.semantic_nodes[&(p.block(), u32::MAX)];
        let published = consumer
            .as_ref()
            .unwrap()
            .state()
            .node_by_tree_local_id(adapter.published_id(menu).unwrap(), tree_id)
            .unwrap();
        assert_eq!(published.role(), Role::Menu);
        assert_eq!(
            published
                .children()
                .filter(|item| item.role() == Role::MenuItem)
                .count(),
            3
        );
        dispatch(
            &mut app,
            &mut ui,
            &mut text,
            &mut clipboard,
            key(KeyCode::Escape, Default::default()),
        );
        assert!(app.view.slash_menu().is_none() && app.view.is_focused());
        assert!(ui.tree.kind(menu).is_none());
        Ok(())
    }

    #[test]
    fn slash_menu_padding_consumes_clicks_and_canvas_paints_focus_ring() -> Result<()> {
        let (mut app, mut ui, mut text) = mount()?;
        let now = Instant::now();
        let mut clipboard = ClipboardService::default();
        focus_editor(&mut app, &mut ui, &mut text);
        // Open the slash menu on the callout directly above the Survey coverage card.
        let (card, card_rect) = app.view.query().host_blocks().next().unwrap();
        let target = app.view.state().child(ParentId::Root, 3).unwrap();
        let end = app.view.state().block_by_id(target)?.end();
        let point = DocPoint::new(target, end);
        app.view.set_selection(point, point)?;
        app.view.type_text(" /")?;
        app.refresh(&mut ui);
        step(&mut app, &mut ui, &mut text, now, 4)?;
        let menu = app.view.slash_menu().unwrap();
        let r = menu.anchor_rect;
        let overlap = r.intersection(card_rect).unwrap();
        // Click inside the 3px side padding where the menu overlaps the Survey coverage card:
        // the point is inside both the card and the menu padding, so it must consume without toggling.
        let pad = [r.x + 1., overlap.y + overlap.height * 0.5];
        assert!(card_rect.contains(pad[0], pad[1]));
        assert!(menu.contains(pad) && menu.item_at(pad).is_none());
        app.press(pad, 1, false, &mut clipboard)?;
        app.refresh(&mut ui);
        step(&mut app, &mut ui, &mut text, now, 5)?;
        assert_eq!(app.view.query().block_rect(card).unwrap().height, 80.);
        assert!(app.view.is_slash_menu_open());
        // Shared boundary between row 0 and row 1 must select row 1 (Heading 1).
        app.press([r.x + 20., r.y + 33.], 1, false, &mut clipboard)?;
        assert!(!app.view.is_slash_menu_open());
        assert_eq!(
            app.view.state().block_by_id(target)?.kind(),
            &BlockKind::Heading { level: 1 }
        );
        // Pressing ArrowUp scrolls the slash menu before the next paint; even after a
        // pre-input layout refresh (`prepare`), clicking the painted Bulleted list row
        // must follow `painted_chrome` and never convert to the scrolled-in CodeBlock.
        let end = app.view.state().block_by_id(target)?.end();
        app.view
            .set_selection(DocPoint::new(target, end), DocPoint::new(target, end))?;
        app.view.type_text(" /")?;
        app.refresh(&mut ui);
        step(&mut app, &mut ui, &mut text, now, 6)?;
        let bullet = app
            .painted_chrome
            .iter()
            .find(|i| {
                i.node.role == fret_core::semantics::SemanticsRole::MenuItem
                    && i.node.label.as_deref() == Some("Bulleted list")
            })
            .unwrap()
            .bounds;
        app.view.slash_menu_key(RichKey::Up)?;
        // Simulate native `prepare_input_layout` updating `self.semantics` before `PointerDown`.
        app.prepare(app.bounds, &mut text, false);
        app.press([bullet.x + 16., bullet.y + 10.], 1, false, &mut clipboard)?;
        assert_eq!(
            app.view.state().block_by_id(target)?.kind(),
            &BlockKind::Heading { level: 1 }
        );
        // Keyboard focus ring stays visible on the document canvas even when the caret is offscreen.
        let stream_btn = app.chrome.named_node("stream_btn").unwrap();
        ui.tree.set_focus(Some(stream_btn));
        dispatch(
            &mut app,
            &mut ui,
            &mut text,
            &mut clipboard,
            key(KeyCode::Tab, Default::default()),
        );
        assert_eq!(
            ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
            Some(app.bridge.node())
        );
        assert!(ui.tree.focus_visible());
        app.view.set_scroll(app.view.scroll_limit());
        app.refresh(&mut ui);
        step(&mut app, &mut ui, &mut text, now, 10)?;
        let data = render(&ui, &text)?;
        let focus_px = fret_render::Color::from_srgb8(0x19, 0x68, 0xb8, 0xff);
        let b = app.bounds;
        let sample = |x: f32, y: f32| {
            let at = (y as usize * SIZE[0] as usize + x as usize) * 4;
            fret_render::Color::from_srgb8(data[at], data[at + 1], data[at + 2], data[at + 3])
        };
        assert_eq!(sample(b.x + b.width * 0.5, b.y + 1.), focus_px);
        Ok(())
    }
}
