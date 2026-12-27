use std::{collections::HashMap, sync::Arc};

use fret_core::{NodeId, OccupantId, UiTree, UiValue};
use fret_data::{
    DataStore,
    patch::InstanceId,
    runtime::{BundleError, MountedBundle},
};

use super::super::inspection::is_bundle_subject;
use super::devtools_skin::Appearance;

#[derive(Debug, Default)]
pub(super) struct BundleInspection {
    captured: HashMap<InstanceId, OccupantId>,
    style_published: bool,
}

impl BundleInspection {
    /// Whether any captures still need reconciliation. Call `sync` during the
    /// surface frame while this is true, passing `None` for the selection after
    /// F12 closes. An omitted live bundle stays pending. `sync` drops records for
    /// unmounted roots and releases captures on bundles as they reappear.
    pub(in crate::session) fn has_pending_release(&self) -> bool {
        !self.captured.is_empty()
    }

    pub(super) fn forget_unmounted(&mut self, instance: InstanceId) {
        self.captured.remove(&instance);
    }

    pub(super) fn needs_sync(&self) -> bool {
        self.has_pending_release() || self.style_published
    }

    pub(super) fn sync<'mount>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        mounts: impl Iterator<Item = &'mount mut MountedBundle>,
        selected: Option<NodeId>,
    ) -> Result<(), BundleError> {
        if selected.is_none() && !self.needs_sync() {
            return Ok(());
        }
        self.captured.retain(|_, root| root.is_live_in(tree));
        let mut matched = false;
        let mut model = UiValue::Null;
        for mount in mounts {
            if mount.check_control_owner(tree, store).is_err() {
                continue;
            }
            let instance = mount.root_instance();
            if let Some(node) =
                selected.filter(|&node| !matched && is_bundle_subject(tree, root, mount, node))
            {
                if let Some(root) = tree.occupant_id(mount.root()) {
                    self.captured.insert(instance, root);
                }
                mount.inspect_style(tree, store, Some(node))?;
                model = style_model(tree, store, mount, node);
                matched = true;
            } else if self.captured.contains_key(&instance) {
                mount.inspect_style(tree, store, None)?;
                self.captured.remove(&instance);
            }
        }
        if let Some(path) = store.find_path(Appearance::BUNDLE_STYLE) {
            let _ = store.set(path, model);
            self.style_published = store.get(path).is_some_and(|value| *value != UiValue::Null);
        }
        Ok(())
    }
}

fn style_model(tree: &UiTree, store: &DataStore, mount: &MountedBundle, node: NodeId) -> UiValue {
    let Some(trace) = mount.style_trace(tree, store, node) else {
        return UiValue::Null;
    };
    let properties = trace
        .map(|(name, _, origin, dependencies)| {
            let dependencies = dependencies
                .into_iter()
                .map(|path| {
                    let redacted = store.is_diagnostic_redacted(path);
                    let name = (!redacted).then(|| store.resolve_path(path)).flatten();
                    object([
                        ("id", path.0.into()),
                        ("name", name.map_or(UiValue::Null, UiValue::from)),
                        ("redacted", redacted.into()),
                    ])
                })
                .collect::<Vec<_>>();
            object([
                ("property", name.into()),
                ("origin", origin.into()),
                ("dependencies", UiValue::List(dependencies.into())),
            ])
        })
        .collect::<Vec<_>>();
    object([
        ("available", true.into()),
        ("properties", UiValue::List(properties.into())),
    ])
}

fn object<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(Arc::new(
        fields
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use std::iter::successors;

    use fret_core::{
        InputDeviceId, InputEvent, KeyCode, KeyStroke, layout::ViewportMetrics,
        text::TextLayoutCache,
    };
    use fret_data::{PathPrivacy, frame::SurfaceFrameInput, runtime::BundleMountOptions};
    use fret_devtools::DevToolsView;

    use super::*;
    use crate::{
        HostApp, SurfaceId,
        session::{HostedSurface, bundle_fixture},
    };

    struct BundleApp(MountedBundle);

    impl HostApp for BundleApp {
        fn frame_mount_group(
            &mut self,
            _: SurfaceId,
        ) -> (
            impl Iterator<Item = &mut fret_data::patch::MountedBlueprint>,
            impl Iterator<Item = &mut MountedBundle>,
        ) {
            (std::iter::empty(), std::iter::once(&mut self.0))
        }
    }

    fn f12() -> InputEvent {
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Function(12), Default::default()),
            repeat: false,
        }
    }

    fn select_style(ui: &mut HostedSurface, node: NodeId) {
        ui.inspector
            .tools
            .select(&mut ui.tree, &mut ui.store, &mut [], Some(node))
            .unwrap();
        ui.inspector
            .tools
            .set_view(&mut ui.tree, &mut ui.store, DevToolsView::Style)
            .unwrap();
    }

    #[test]
    fn inspector_sync_preserves_mod_diagnostics_and_scratch() {
        use crate::session::{HostEnvironment, SurfaceCoordinates};
        use fret_core::{
            ModFrameUsage, PointerId,
            runtime::{ModRuntimeState, ModRuntimeUsage},
        };

        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let bundle = bundle_fixture::compile_bundle(
            "@fret(1)\nexport component App() { frame &sample(w: 40px, h: 20px) }",
        )
        .mount("App", &mut tree, &mut store, Default::default())
        .unwrap();
        let root = bundle.root();
        let mut app = BundleApp(bundle);
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &f12()
            )
            .unwrap()
        );

        for view in [DevToolsView::Elements, DevToolsView::Style] {
            if view == DevToolsView::Style {
                select_style(&mut ui, root);
            }
            let id = ui.tree.register_mod_runtime(ModFrameUsage::default());
            assert_eq!(
                ui.tree.record_mod_runtime_usage(
                    id,
                    ModFrameUsage {
                        resources: ModRuntimeUsage {
                            offscreen_layers: 1,
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                ),
                Some(ModRuntimeState::Quarantined)
            );
            let mut input =
                SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
            ui.prepare_input_layout(
                SurfaceId::ROOT,
                &InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [2.0; 2],
                    delta: [0.0; 2],
                },
                input,
                &mut text,
                &mut app,
            )
            .unwrap();
            let scratch = ui.tree.push_scratch_str("host frame scratch").unwrap();
            if view == DevToolsView::Style {
                HostEnvironment {
                    theme: Some(winit::window::Theme::Light),
                    ..Default::default()
                }
                .sync(
                    SurfaceId::ROOT,
                    &mut ui,
                    &mut app,
                    &mut input,
                    SurfaceCoordinates::new([640, 480], 1.0, 1.0),
                );
            }
            ui.flush_with_mount_deltas(&mut text, [], |_, _, _, _| {})
                .unwrap();
            ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
                .unwrap();
            assert_eq!(ui.inspector.tools.view(), Some(view));
            assert_eq!(
                ui.tree.resolve_str(&[], scratch),
                Some("host frame scratch")
            );
            let [diagnostic] = ui.tree.last_mod_frame_diagnostics() else {
                panic!("expected one quota diagnostic")
            };
            assert_eq!(
                (diagnostic.mod_id, diagnostic.diagnostic.code),
                (id, "W603")
            );
        }
    }

    #[test]
    fn retired_inspector_subject_clears_bundle_style() {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        let bundle = bundle_fixture::compile_bundle(
            "@fret(1)\nexport component App() { frame &sample(w: 40px, h: 20px, opacity: 0.75) }",
        )
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|options| options.parent = Some(root)),
        )
        .unwrap();
        let subject = bundle.named_node("sample").unwrap();
        let mut app = BundleApp(bundle);
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &f12()
            )
            .unwrap()
        );
        select_style(&mut ui, subject);
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        let model = ui.store.find_path(Appearance::BUNDLE_STYLE).unwrap();
        assert!(matches!(ui.store.get(model), Some(UiValue::Object(_))));
        assert!(ui.inspector.has_pending_bundle_release());
        ui.unmount_bundle(app.0).unwrap();
        assert!(!ui.inspector.has_pending_bundle_release());
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut ())
            .unwrap();
        assert!(ui.inspector.is_open());
        assert_eq!(ui.store.get(model), Some(&UiValue::Null));
    }

    #[test]
    fn f12_picks_inspects_and_releases_the_only_builder_mount() {
        use crate::{AppHost, FontPolicy, HostConfig, LiveMount};
        use fret_core::{PointerButton, PointerId};

        const SOURCE: &str = r#"@fret(1)
export component App() {
    col(w: 100vw, h: 100vh) { frame &sample(w: 40px, h: 30px, opacity: 0.75) }
}
"#;
        for direct in [false, true] {
            let mut session = AppHost::with_mount(HostConfig::new("App", 640, 480), |parts| {
                if direct {
                    Ok(LiveMount::mount_bundle(
                        parts,
                        &bundle_fixture::compile_bundle(SOURCE),
                        "App",
                        Default::default(),
                    )
                    .unwrap())
                } else {
                    LiveMount::mount_blueprint(
                        parts,
                        fret_data::parse_blueprint(SOURCE)?,
                        "App",
                        Default::default(),
                    )
                }
            })
            .unwrap()
            .with_fonts(FontPolicy::BundledOnly)
            .into_session()
            .unwrap();
            let id = SurfaceId::ROOT;
            let ui = session.surface_mut(id).unwrap();
            let sample = ui.live_mount().unwrap().named_node("sample").unwrap();
            let mut text = TextLayoutCache::new();
            text.register_font_bytes(ttf_noto_sans::REGULAR);
            let input =
                SurfaceFrameInput::new(ui.root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
            let device = InputDeviceId::DEFAULT;
            ui.step_with_app(id, input, &mut text, &mut ()).unwrap();
            assert!(
                ui.inspector_input(id, &mut (), true, device, &f12())
                    .unwrap()
            );
            ui.inspector
                .tools
                .set_picking(&mut ui.tree, &mut ui.store, true)
                .unwrap();
            let pick = InputEvent::PointerDown {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                point: [5.0, 5.0],
            };
            assert!(
                ui.inspector_input(id, &mut (), true, device, &pick)
                    .unwrap()
            );
            assert_eq!(ui.inspector.tools.selected(), Some(sample));
            ui.inspector
                .tools
                .set_view(&mut ui.tree, &mut ui.store, DevToolsView::Style)
                .unwrap();
            ui.step_with_app(id, input, &mut text, &mut ()).unwrap();
            let style = if direct {
                ui.store.find_path(Appearance::BUNDLE_STYLE).unwrap()
            } else {
                ui.inspector.tools.panel_state_path("style").unwrap()
            };
            let model = ui.store.get(style).unwrap().as_object().unwrap();
            assert_eq!(model["available"], true.into());
            assert!(
                model["properties"]
                    .as_list()
                    .unwrap()
                    .iter()
                    .any(|property| {
                        property.as_object().unwrap()["property"].as_str() == Some("opacity")
                    })
            );
            assert_eq!(ui.inspector.has_pending_bundle_release(), direct);
            assert!(
                ui.inspector_input(id, &mut (), true, device, &f12())
                    .unwrap()
            );
            assert!(!ui.inspector.is_open());
            if direct {
                let bundle = ui.live_mount.as_mut().unwrap().mounts_mut().1.unwrap();
                assert!(bundle.style_trace(&ui.tree, &ui.store, sample).is_none());
                assert_eq!(ui.store.get(style), Some(&UiValue::Null));
            }
            assert!(!ui.inspector.has_pending_bundle_release());
        }
    }

    #[test]
    fn f12_inspects_an_untracked_bundle_and_releases_the_capture_on_close() {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let opacity = store.path("sample.opacity");
        assert!(store.set(opacity, 0.75.into()));
        let bundle = bundle_fixture::compile_bundle(
            r#"@fret(1)
extern readonly opacity: Ratio = "sample.opacity"

export component App() {
    frame &sample(w: 40px, h: 30px, opacity: opacity)
}
"#,
        );
        let mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[opacity]),
            )
            .unwrap();
        let root = mount.root();
        let sample = mount.named_node("sample").unwrap();
        assert!(mount.style_trace(&tree, &store, sample).is_none());
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        let mut app = BundleApp(mount);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let size = [640, 480];
        let input = SurfaceFrameInput::new(
            root,
            ViewportMetrics::new(size.map(|axis| axis as f32)),
            1.0,
            0.0,
        );
        let toggle = f12();
        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &toggle
            )
            .unwrap()
        );
        let panel = ui.inspector.tools.root().unwrap();
        select_style(&mut ui, sample);

        let path = ui.store.find_path(Appearance::BUNDLE_STYLE).unwrap();
        for redacted in [false, true] {
            if redacted {
                assert!(ui.store.set_privacy(opacity, PathPrivacy::Secret));
            }
            ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
                .unwrap();
            let model = ui.store.get(path).unwrap().as_object().unwrap();
            assert_eq!(model["available"], true.into());
            let property = model["properties"]
                .as_list()
                .unwrap()
                .iter()
                .map(|property| property.as_object().unwrap())
                .find(|property| property["property"].as_str() == Some("opacity"))
                .unwrap();
            assert_eq!(property["origin"], "inline".into());
            let [dependency] = property["dependencies"].as_list().unwrap() else {
                panic!("expected one opacity dependency");
            };
            let dependency = dependency.as_object().unwrap();
            assert_eq!(dependency["redacted"], redacted.into());
            assert_eq!(
                dependency["name"].as_str(),
                (!redacted).then_some("sample.opacity")
            );
            let panel_shows = |label| {
                ui.tree.node_ids().any(|node| {
                    ui.tree
                        .text_content(node)
                        .is_some_and(|text| text.as_str() == label)
                        && ui.tree.is_painted(node)
                        && ui
                            .tree
                            .paint_bounds(node)
                            .is_some_and(|rect| rect.width > 0.0 && rect.height > 0.0)
                        && successors(Some(node), |&node| ui.tree.parent(node))
                            .any(|node| node == panel)
                })
            };
            assert!(panel_shows("opacity / inline"));
            assert_eq!(panel_shows("sample.opacity"), !redacted);
            assert_eq!(panel_shows("Redacted"), redacted);
            let capture = if redacted {
                "FRET_BUNDLE_INSPECTOR_REDACTED_PNG"
            } else {
                "FRET_BUNDLE_INSPECTOR_PNG"
            };
            if let Some(path) = std::env::var_os(capture) {
                capture_panel(&ui, &text, size, path);
            }
        }

        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &toggle
            )
            .unwrap()
        );
        assert!(!ui.inspector.is_open());
        assert!(ui.tree.kind(panel).is_none());
        assert_eq!(ui.store.get(path), Some(&UiValue::Null));
        assert!(app.0.style_trace(&ui.tree, &ui.store, sample).is_none());
    }

    #[test]
    fn f12_retains_the_release_until_the_bundle_is_synchronized() {
        release_after_bundle_returns(false);
    }

    #[test]
    fn replacing_the_surface_root_in_the_same_tree_keeps_pending_bundle_release() {
        release_after_bundle_returns(true);
    }

    fn release_after_bundle_returns(replace_root: bool) {
        struct Mounts {
            a: MountedBundle,
            b: MountedBundle,
            show_a: bool,
        }
        impl HostApp for Mounts {
            fn frame_mount_group(
                &mut self,
                _: SurfaceId,
            ) -> (
                impl Iterator<Item = &mut fret_data::patch::MountedBlueprint>,
                impl Iterator<Item = &mut MountedBundle>,
            ) {
                (
                    std::iter::empty(),
                    self.show_a
                        .then_some(&mut self.a)
                        .into_iter()
                        .chain(std::iter::once(&mut self.b)),
                )
            }
        }

        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        let bundle = bundle_fixture::compile_bundle(
            "@fret(1)\nexport component App() { frame &sample(w: 40px, opacity: 0.75) }\n",
        );
        let mut mount = || {
            bundle
                .mount(
                    "App",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default().with(|options| options.parent = Some(root)),
                )
                .unwrap()
        };
        let mut app = Mounts {
            a: mount(),
            b: mount(),
            show_a: true,
        };
        let sample = app.a.named_node("sample").unwrap();
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let toggle = f12();
        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &toggle
            )
            .unwrap()
        );
        select_style(&mut ui, sample);
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(app.a.style_trace(&ui.tree, &ui.store, sample).is_some());
        assert!(ui.inspector.bundle.has_pending_release());

        app.show_a = false;
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        if replace_root {
            let replacement = ui.tree.spawn(fret_core::NodeKind::Box, Default::default());
            ui.tree.append_child(replacement, root).unwrap();
            ui.root = replacement;
        } else {
            assert!(
                ui.inspector_input(
                    SurfaceId::ROOT,
                    &mut app,
                    true,
                    InputDeviceId::DEFAULT,
                    &toggle
                )
                .unwrap()
            );
        }
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(!ui.inspector.is_open());
        assert!(app.a.style_trace(&ui.tree, &ui.store, sample).is_some());
        assert!(ui.inspector.has_pending_bundle_release());

        app.show_a = true;
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(app.a.style_trace(&ui.tree, &ui.store, sample).is_none());
        assert!(!ui.inspector.has_pending_bundle_release());
    }

    #[test]
    fn removing_a_host_slot_retires_the_direct_bundle_and_forgets_its_capture() {
        use fret_base::{BaseRuntime, CONTROL_TAGS};
        use fret_core::PointerId;
        use fret_data::{parse_blueprint, patch::MountedBlueprint};

        struct Mounts {
            source: Option<MountedBlueprint>,
            parent: Option<MountedBundle>,
            child: Option<MountedBundle>,
        }

        impl HostApp for Mounts {
            fn frame_mount_group(
                &mut self,
                _: SurfaceId,
            ) -> (
                impl Iterator<Item = &mut MountedBlueprint>,
                impl Iterator<Item = &mut MountedBundle>,
            ) {
                (
                    self.source.iter_mut(),
                    self.parent.iter_mut().chain(self.child.iter_mut()),
                )
            }
        }

        for remove_after_layout in [false, true] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let (mut app, root) = if remove_after_layout {
                let parent = bundle_fixture::compile_bundle(
                    r#"@fret(1)
export component App() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        if container.w > 150px { host_slot(key: "child") }
    }
}
"#,
                )
                .mount("App", &mut tree, &mut store, Default::default())
                .unwrap();
                let root = parent.root();
                (
                    Mounts {
                        source: None,
                        parent: Some(parent),
                        child: None,
                    },
                    root,
                )
            } else {
                let source = parse_blueprint(
                    r#"@fret(1)
export component App() {
    state attached: Bool = true
    col { if attached { host_slot(key: "child") } }
}
"#,
                )
                .unwrap()
                .compile(&[])
                .unwrap()
                .mount(&mut tree, &mut store, "App", Default::default())
                .unwrap();
                let root = source.root();
                (
                    Mounts {
                        source: Some(source),
                        parent: None,
                        child: None,
                    },
                    root,
                )
            };
            let mut ui = HostedSurface::new(tree, store, BaseRuntime::default(), root);
            let mut text = TextLayoutCache::new();
            text.register_font_bytes(ttf_noto_sans::REGULAR);
            let input = |width| {
                SurfaceFrameInput::new(root, ViewportMetrics::new([width, 480.0]), 1.0, 0.0)
            };
            ui.step_with_app(SurfaceId::ROOT, input(640.0), &mut text, &mut app)
                .unwrap();
            let slot = app
                .source
                .as_ref()
                .and_then(|source| source.host_slot("child"))
                .or_else(|| {
                    app.parent
                        .as_ref()
                        .and_then(|parent| parent.host_slot("child"))
                })
                .unwrap();
            let child = bundle_fixture::compile_bundle(
                r#"@fret(1)
export component App() {
    toggle &toggle(value: false) {
        frame &sample(w: 40px, h: 20px, opacity: 0.75) @wire(headless::Toggle::Trigger) as part trigger
    }
}
"#,
            )
            .mount(
                "App",
                &mut ui.tree,
                &mut ui.store,
                BundleMountOptions::default()
                    .with(|options| options.parent = Some(slot))
                    .with_tags(CONTROL_TAGS),
            )
            .unwrap();
            ui.controls
                .attach_bundle(&mut ui.tree, &mut ui.store, &child)
                .unwrap();
            let toggle = child.named_node("toggle").unwrap();
            let control = ui.controls.control(toggle).unwrap();
            let sample = child.named_node("sample").unwrap();
            app.child = Some(child);

            assert!(
                ui.inspector_input(
                    SurfaceId::ROOT,
                    &mut app,
                    true,
                    InputDeviceId::DEFAULT,
                    &f12()
                )
                .unwrap()
            );
            select_style(&mut ui, sample);
            ui.step_with_app(SurfaceId::ROOT, input(640.0), &mut text, &mut app)
                .unwrap();
            assert!(ui.inspector.has_pending_bundle_release());
            assert!(
                app.child
                    .as_ref()
                    .unwrap()
                    .style_trace(&ui.tree, &ui.store, sample)
                    .is_some()
            );

            let next = if remove_after_layout {
                let next = input(100.0);
                let event = InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [2.0, 2.0],
                    delta: [0.0; 2],
                };
                ui.prepare_input_layout(SurfaceId::ROOT, &event, next, &mut text, &mut app)
                    .unwrap();
                next
            } else {
                let attached = app
                    .source
                    .as_ref()
                    .unwrap()
                    .state_path(None, "attached")
                    .unwrap();
                assert!(ui.store.set(attached, false.into()));
                let next = input(640.0);
                ui.flush_mounts_with_app(SurfaceId::ROOT, Some(next), &mut text, &mut app)
                    .unwrap();
                next
            };
            assert!(ui.inspector.is_open());
            assert!(!ui.inspector.has_pending_bundle_release());
            assert_eq!(app.child.as_ref().unwrap().root(), NodeId::default());
            assert!(ui.tree.kind(slot).is_none());
            assert!(ui.tree.kind(sample).is_none());
            assert!(ui.controls.state(control).is_none());
            ui.step_with_app(SurfaceId::ROOT, next, &mut text, &mut app)
                .unwrap();
            ui.unmount_bundle(app.child.take().unwrap()).unwrap();
            ui.step_with_app(SurfaceId::ROOT, next, &mut text, &mut app)
                .unwrap();
            assert!(!ui.inspector.has_pending_bundle_release());
        }
    }

    #[test]
    fn sync_retires_captures_when_an_absent_bundle_is_permanently_unmounted() {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        let bundle = bundle_fixture::compile_bundle(
            "@fret(1)\nexport component App() { frame &sample(w: 40px, opacity: 0.75) }\n",
        );
        let mut mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with(|options| options.parent = Some(root)),
            )
            .unwrap();
        let sample = mount.named_node("sample").unwrap();
        let mut inspection = BundleInspection::default();
        inspection
            .sync(
                &mut tree,
                &mut store,
                root,
                std::iter::once(&mut mount),
                Some(sample),
            )
            .unwrap();
        assert!(mount.style_trace(&tree, &store, sample).is_some());

        inspection
            .sync(&mut tree, &mut store, root, std::iter::empty(), None)
            .unwrap();
        assert!(inspection.has_pending_release());
        mount.unmount(&mut tree, &mut store).unwrap();
        inspection
            .sync(&mut tree, &mut store, root, std::iter::empty(), None)
            .unwrap();
        assert!(inspection.captured.is_empty());
        assert!(!inspection.has_pending_release());
    }

    fn capture_panel(
        ui: &HostedSurface,
        text: &TextLayoutCache,
        [width, height]: [u32; 2],
        path: std::ffi::OsString,
    ) {
        use fret_cpu::{CpuTarget, CpuUiRenderer};
        use fret_render::DamageRegion;

        let stride = width as usize * 4;
        let mut pixels = vec![0; stride * height as usize];
        CpuUiRenderer::new()
            .render(
                ui.draw_list(),
                CpuTarget {
                    pixels: &mut pixels,
                    width,
                    height,
                    stride,
                    format: Default::default(),
                    scale_factor: 1.0,
                },
                DamageRegion::FULL,
                text,
            )
            .unwrap();
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
}
