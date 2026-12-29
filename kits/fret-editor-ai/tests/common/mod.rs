use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    FocusMode, InputEvent, InputResponse, KeyCode, NodeId, NodeKind, NodeStyle, UiTree,
    input::ControlKeys,
    layout::{LayoutPass, Length, Position, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_with_overlay},
    text::{
        TextInputOutcome, TextInputProjection, TextInputRequest, TextInputStamp, TextInputTarget,
    },
};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_editor::*;
use fret_editor_ai::{AiStreamPacket::*, *};
use fret_render::{Color, DrawList, Rect};

pub const SIZE: [u32; 2] = [820, 620];
pub const CODE: &str = r#"pub fn sample_path(points: &[Point], spacing: f32) -> Trail {
    let mut trail = Trail::new();
    let mut cursor = 0.0;

    for pair in points.windows(2) {
        let edge = pair[1] - pair[0];
        let length = edge.length();

        while cursor < length {
            let t = cursor / length;
            trail.push(pair[0] + edge * t);
            cursor += spacing;
        }
        cursor -= length;
    }
    trail
}

impl Trail {
    pub fn new() -> Self {
        Self { points: Vec::new() }
    }

    pub fn push(&mut self, point: Point) {
        self.points.push(point);
    }
}
"#;
pub struct Surface {
    pub tree: UiTree,
    pub root: NodeId,
    pub node: NodeId,
    pub cache: TextLayoutCache,
    pub view: EditorView,
    pub store: SharedEditorStore,
    pub ai: AiEditSession,
    pub ghost: GhostDiffSession,
    pub prompt: Option<(InlinePromptSession, MountedBundle)>,
    restore_draft_focus: Option<TextInputStamp>,
    pub base: BaseRuntime,
    pub data: DataStore,
}
impl Surface {
    pub fn new(light: bool) -> Self {
        let mut cache = TextLayoutCache::with_bundled_fonts();
        for font in [
            include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
                .as_slice(),
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        ] {
            assert_eq!(cache.register_font_bytes(font), 1)
        }
        let store = SharedEditorStore::default();
        let doc = store.borrow_mut().open_document(
            &format!("{CODE}{}", "\n".repeat(30)),
            SettlementMode::Standalone,
        );
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        view.set_grammar(Box::new(RustGrammar));
        let mut theme = if light {
            EditorTheme::light()
        } else {
            EditorTheme::dark()
        };
        theme.background = if light {
            Color::WHITE
        } else {
            Color::from_srgb8(30, 31, 34, 255)
        };
        view.set_theme(theme);
        view.set_config(EditorViewConfig::default().with(|c| {
            c.font_size = 15.;
            c.highlight_active_line = false;
            c.minimap.width = 64.;
        }));
        let mut tree = UiTree::default();
        let style = NodeStyle::default().with(|s| {
            s.width = Length::Px(SIZE[0] as f32);
            s.height = Length::Px(SIZE[1] as f32)
        });
        let root = tree.spawn(NodeKind::Box, style.clone());
        let node = tree
            .spawn_child(
                root,
                NodeKind::Box,
                style.with(|s| {
                    s.position = Position::Absolute;
                    s.focus_mode = FocusMode::All
                }),
            )
            .unwrap();
        view.mount_overlay(node);
        tree.set_control_keys(root, ControlKeys::WHEEL);
        tree.set_focus(Some(node));
        view.add_layer(StickyScrollLayer::default());
        view.set_scope_headers(Some(ScopeHeaderIndex::from_headers(
            view.rope().id(),
            [ScopeHeader::new(0, 16, ScopeHeaderKind::Function)],
        )));
        let ai =
            AiEditSession::new(AiSessionId(42), &store.borrow(), doc, Default::default()).unwrap();
        let ghost = GhostDiffSession::attach(&mut view);
        let mut s = Self {
            tree,
            root,
            node,
            cache,
            view,
            store,
            ai,
            ghost,
            prompt: None,
            restore_draft_focus: None,
            base: BaseRuntime::default(),
            data: DataStore::new(),
        };
        s.sync();
        s.view.set_scroll(0., 48.);
        s.sync();
        assert!(s.view.snapshot().top_occlusion_px() > 0.);
        s
    }
    pub fn open(&mut self, light: bool) -> NodeId {
        self.open_at(6, light)
    }
    pub fn open_at(&mut self, line: usize, light: bool) -> NodeId {
        let mut header = InlinePromptHeader::default();
        header.title = "Edit with AI".into();
        header.status_label = "sample_path".into();
        let prompt =
            InlinePromptSession::open(line, header, Default::default(), &mut self.view).unwrap();
        let bundle =
            FretBundle::compile_single_module_with_tags(INLINE_PROMPT_FRET_BLUEPRINT, CONTROL_TAGS)
                .unwrap();
        let params = [("light", UiValue::Bool(light))];
        let mut mount = bundle
            .mount(
                "InlinePrompt",
                &mut self.tree,
                &mut self.data,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with(|o| {
                        o.parent = Some(self.root);
                        o.parameters = &params;
                    }),
            )
            .unwrap();
        self.base
            .attach_bundle(&mut self.tree, &mut self.data, &mount)
            .unwrap();
        self.base
            .flush_bundle(&mut self.tree, &mut self.data, &mut mount)
            .unwrap();
        let editor = mount.named_node("draft").unwrap();
        assert_eq!(self.tree.parent(mount.root()), self.tree.parent(self.node));
        self.prompt = Some((prompt, mount));
        self.sync();
        self.tree.set_focus(Some(editor));
        self.sync();
        assert_eq!(self.tree.focused(), Some(editor));
        editor
    }
    pub fn dispatch(&mut self, event: InputEvent) -> InputResponse {
        let close = matches!(&event, InputEvent::KeyDown{stroke,repeat:false} if stroke.key==KeyCode::Escape)
            && self.prompt.as_ref().is_some_and(|(_, mount)| {
                mount.named_node("draft").is_some_and(|id| {
                    self.tree.focused() == Some(id) && self.tree.marked_range_utf16(id).is_none()
                })
            });
        if self.tree.focused() == Some(self.node)
            && self.view.is_focused()
            && matches!(
                event,
                InputEvent::TextCommit(_) | InputEvent::ImePreedit { .. }
            )
        {
            let target: &mut dyn TextInputTarget = &mut self.view;
            let TextInputProjection::Public(input) = target.input_projection() else {
                panic!()
            };
            let stamp = input.stamp();
            let result = target.apply_input(match &event {
                InputEvent::TextCommit(text) => TextInputRequest::InsertText {
                    expected: stamp,
                    text: text.as_str().into(),
                },
                InputEvent::ImePreedit {
                    text,
                    selection_utf16,
                } => {
                    let end = text.encode_utf16().count();
                    TextInputRequest::SetMarkedText {
                        expected_target: stamp.target,
                        expected_content: stamp.content,
                        expected_composition: stamp.composition,
                        replace_range_utf16: None,
                        text: text.as_str().into(),
                        relative_selection_utf16: selection_utf16
                            .as_ref()
                            .map_or([end, end], |r| [r.start, r.end]),
                        clauses: Vec::new(),
                    }
                }
                _ => unreachable!(),
            });
            assert_eq!(result, Ok(TextInputOutcome::Applied));
            self.sync();
            return InputResponse::default().with(|r| r.consumed = true);
        }
        let wheel = match &event {
            InputEvent::Wheel {
                point, modifiers, ..
            }
            | InputEvent::TrackpadScroll {
                point, modifiers, ..
            } if !modifiers.ctrl => Some((*point, event.clone())),
            _ => None,
        };
        let response = self.base.dispatch(
            &mut self.tree,
            &mut self.data,
            self.root,
            event,
            Default::default(),
        );
        if let Some((point, event)) = wheel
            && response.target == Some(self.root)
        {
            let delta = if matches!(
                event,
                InputEvent::TrackpadScroll {
                    phase: fret_core::ScrollPhase::Cancelled,
                    ..
                }
            ) {
                [0.; 2]
            } else {
                response
                    .controller_delta()
                    .or_else(|| UiTree::normalize_wheel_delta(&event))
                    .unwrap_or_default()
            };
            let remaining = self.view.scroll_at(point, delta);
            self.tree.bubble_wheel_after(
                self.root,
                response.pointer_device,
                &event,
                self.root,
                remaining,
            );
        }
        self.data.publish_frame(&mut self.tree, []).unwrap();
        if close && !response.ime_owned {
            self.restore_draft_focus = None;
            let (prompt, mount) = self.prompt.take().unwrap();
            self.base
                .unmount_bundle(&mut self.tree, &mut self.data, mount)
                .unwrap();
            assert!(prompt.close(&mut self.view));
            if self.tree.eligibility(self.node).is_focus_eligible() {
                self.tree.set_focus(Some(self.node));
            }
        }
        self.sync();
        response
    }
    pub fn sync(&mut self) {
        let metrics = ViewportMetrics::new(SIZE.map(|n| n as f32));
        self.tree
            .layout(LayoutPass::new(metrics).with_text(&mut self.cache, 1.));
        let focused = self.tree.focused() == Some(self.node);
        if focused != self.view.is_focused() {
            self.restore_draft_focus = None;
            self.view.set_focused(focused, 0);
        }
        self.ai.reconcile(&self.store.borrow());
        self.ghost
            .sync(&self.ai, &mut self.view, &mut self.cache)
            .unwrap();
        if self
            .prompt
            .as_ref()
            .is_some_and(|(session, _)| !session.is_open(&self.view))
        {
            let (session, mount) = self.prompt.take().unwrap();
            let was_draft = self.tree.focused() == mount.named_node("draft");
            self.restore_draft_focus = None;
            session.close(&mut self.view);
            self.base
                .unmount_bundle(&mut self.tree, &mut self.data, mount)
                .unwrap();
            if was_draft && self.tree.eligibility(self.node).is_focus_eligible() {
                self.tree.set_focus(Some(self.node));
                self.view.set_focused(true, 0);
            }
        }
        let f = self
            .view
            .prepare_frame(self.tree.bounds(self.node).unwrap(), &mut self.cache);
        if let Some((session, mount)) = &mut self.prompt {
            self.base
                .flush_bundle(&mut self.tree, &mut self.data, mount)
                .unwrap();
            let draft = mount.named_node("draft").unwrap();
            let Some(r) = session.handle().content_rect(f) else {
                if self.tree.focused() == Some(draft) {
                    self.tree.set_focus(Some(self.node));
                    self.view.set_focused(true, 0);
                    self.restore_draft_focus = Some(self.view.input_status().stamp());
                }
                self.tree.set_control_hidden(draft, true);
                self.tree.set_control_hidden(mount.root(), true);
                self.tree
                    .layout(LayoutPass::new(metrics).with_text(&mut self.cache, 1.));
                return;
            };
            self.tree.set_control_hidden(mount.root(), false);
            self.tree.set_control_hidden(draft, false);
            assert_eq!(r.intersection(f.interactive_code_rect()), Some(r));
            self.tree
                .node_mut(mount.root())
                .unwrap()
                .edit_style(|s| {
                    s.position = Position::Absolute;
                    s.inset.left = Some(Length::Px(r.x));
                    s.inset.top = Length::Px(r.y);
                    s.width = Length::Px(r.width);
                    s.height = Length::Px(r.height)
                })
                .unwrap();
            self.tree
                .layout(LayoutPass::new(metrics).with_text(&mut self.cache, 1.));
            let now = self.view.input_status().stamp();
            if let Some(prior) = self.restore_draft_focus.take()
                && self.tree.focused() == Some(self.node)
                && prior.target == now.target
                && prior.content.doc_rev == now.content.doc_rev
                && prior.composition == now.composition
                && self.view.active_preedit().is_none()
            {
                self.tree.set_focus(Some(draft));
                self.view.set_focused(false, 0);
            }
            let actual = self.tree.bounds(mount.root()).unwrap();
            assert_eq!(actual, Rect::new(r.x, r.y, r.width, r.height));
        }
    }
    pub fn draw(&mut self) -> DrawList {
        self.sync();
        let mut list = DrawList::default();
        extract_draw_list_with_overlay(
            &self.tree,
            self.root,
            &mut self.cache,
            &mut PaintCache::default(),
            1.,
            &mut list,
            &mut self.view,
        );
        assert!(list.is_balanced());
        assert!(!list.glyphs().is_empty());
        list
    }
    pub fn stream(&mut self, id: u64, old: &str, new: &str, ready: bool) {
        let start = CODE.find(old).unwrap();
        let hunk_id = AiHunkId(id);
        let s = self.store.borrow();
        self.ai
            .apply_packet(
                &s,
                BeginHunk {
                    hunk_id,
                    base_revision: 0,
                    range: start..start + old.len(),
                    expected_base: old.into(),
                    seq: StreamSeq(0),
                },
            )
            .unwrap();
        self.ai
            .apply_packet(
                &s,
                DeltaChunk {
                    hunk_id,
                    seq: StreamSeq(1),
                    chunk: new.into(),
                },
            )
            .unwrap();
        if ready {
            self.ai
                .apply_packet(
                    &s,
                    FinishHunk {
                        hunk_id,
                        seq: StreamSeq(2),
                    },
                )
                .unwrap();
        }
    }
}
