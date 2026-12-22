//! Retained scroll progress through compilation, mounted styles, and frame extraction.

use fret_core::{
    FrameClockSample, UiTree, WakeDemand, layout::ViewportMetrics, paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{BlendMode, Color, DrawCmd, DrawList};

const SCENE: &str = r##"@fret(1)
export component Main() {
    stack(@scroll_scope, isolation: .isolate, w: 100px, h: 100vh) {
        scroll_view &scroll(axis: .both, w: 100px, h: 100vh) {
            frame &content(w: 300px, h: 300px, opacity: scroll.progress_y)
        }
        frame &header(w: 100px, h: 20px, opacity: scroll.progress_y,
            translate_x: 20dp * scroll.progress_x, translate_y: -24dp * scroll.progress_y,
            scale: 1.0 + scroll.progress_y, bg: mix_color(#000, #fff, scroll.progress_y))
        frame &overflow(w: 100px, h: 20px, opacity: scroll.can_scroll_y ? 1.0 : 0.0,
            translate_x: scroll.can_scroll_x ? 10dp : 0dp)
        frame &fade(w: 100px, h: 100vh, blend_mode: .dst_in, hit: .none,
            bg: linear_gradient(90deg, [
                (mix_color(#fff, #ffffff00, scroll.progress_y), 0%),
                (#fff, 12%),
                (#fff, 88%),
                (mix_color(#ffffff00, #fff, scroll.progress_y), 100%),
            ]))
    }
}
"##;

#[derive(Default)]
struct Surface {
    tree: UiTree,
    store: DataStore,
    text: TextLayoutCache,
    paint_cache: PaintCache,
    draw_list: DrawList,
    epoch: u64,
}

impl Surface {
    fn frame(&mut self, mount: &mut MountedBundle, height: f32) -> SurfaceFrameResult {
        mount.flush(&mut self.tree, &mut self.store).unwrap();
        self.epoch += 1;
        let input = SurfaceFrameInput::new(
            mount.root(),
            ViewportMetrics::new([100.0, height]),
            1.0,
            0.0,
        )
        .with_clock(FrameClockSample {
            frame_epoch: self.epoch,
            monotonic_ns: self.epoch * 1_000_000_000 / 120,
            dt_seconds: 1.0 / 120.0,
        });
        SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.text,
            paint_cache: &mut self.paint_cache,
            draw_list: &mut self.draw_list,
        }
        .finish_with_bundle_context(
            input,
            &mut [mount],
            (),
            |(), input, tree, text| input.layout(tree, text),
            |(), _, _, _| panic!("scroll progress requested layout feedback"),
            |()| None,
        )
        .unwrap()
    }
}

fn app(source: &str) -> FretBundle {
    FretBundle::compile_single_module(source).unwrap()
}

#[test]
fn scroll_progress_packs_material_uniforms_from_both_axes() {
    use fret_data::{
        runtime::BundleMaterialBinding,
        schema::{UniformDescriptor, UniformType},
    };
    use fret_render::MaterialId;

    let mut ui = Surface::default();
    let effect = ui.store.path("effect");
    assert!(ui.store.set(effect, 0.into()));
    let uniforms = [("horizontal", 0), ("vertical", 4)].map(|(name, offset)| UniformDescriptor {
        name: name.into(),
        kind: UniformType::Float,
        offset,
        required: true,
        semantic: None,
        default: None,
    });
    let binding = BundleMaterialBinding::new("effect", effect, &uniforms).unwrap();
    let id = MaterialId(42);
    let generation = ui
        .store
        .material_registry_mut()
        .register(id, binding.layout().clone())
        .unwrap();
    assert!(
        ui.store
            .set_registered_material(effect, id, generation)
            .unwrap()
    );
    let bundle = app(r#"@fret(1)
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        scroll_view &scroll(axis: .both, w: 100px, h: 100px) { frame(w: 300px, h: 300px) }
        frame(w: 50px, h: 50px) @material("effect", params: {
            horizontal: scroll.progress_x, vertical: scroll.progress_y
        })
    }
}
"#);
    let params = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
        .find(|&ty| bundle.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::Struct))
        .unwrap();
    let records = [(params, ["horizontal", "vertical"].as_slice())];
    let mut mount = bundle
        .mount(
            "Main",
            &mut ui.tree,
            &mut ui.store,
            BundleMountOptions::default()
                .with_record_fields(&records)
                .with_materials(&[binding]),
        )
        .unwrap();
    let scroll = mount.named_node("scroll").unwrap();
    for (offset, expected) in [
        ([0.0, 0.0], [0.0, 0.0]),
        ([50.0, 100.0], [0.25, 0.5]),
        ([50.0, 200.0], [0.25, 1.0]),
    ] {
        let _ = ui.tree.set_scroll_offset(scroll, offset);
        ui.frame(&mut mount, 100.0);
        let payload = ui
            .draw_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DrawCmd::CustomMaterial {
                    material, payload, ..
                } if *material == id => ui.draw_list.material_payload(*payload),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            [0, 4].map(|byte| f32::from_le_bytes(payload[byte..byte + 4].try_into().unwrap())),
            expected
        );
    }
    ui.tree.track_layout_solves(true);
    let allocations = allocation_counter::measure(|| {
        for offset in 1..=120 {
            assert!(ui.tree.set_scroll_offset(scroll, [50.0, offset as f32]));
            ui.frame(&mut mount, 100.0);
        }
    });
    assert_eq!(ui.tree.layout_solve_count(), 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}

#[test]
fn scroll_ticks_update_chrome_and_mask_without_layout_allocations_or_idle_wakes() {
    let mut ui = Surface::default();
    let mut mount = app(SCENE)
        .mount(
            "Main",
            &mut ui.tree,
            &mut ui.store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let [scroll, content, header, fade, overflow] =
        ["scroll", "content", "header", "fade", "overflow"]
            .map(|name| mount.named_node(name).unwrap());
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.scroll_limit(scroll), [200.0, 200.0]);
    for progress in [0.0, 0.5, 1.0, 0.0] {
        let _ = ui.tree.set_scroll_offset(scroll, [100.0, progress * 200.0]);
        ui.frame(&mut mount, 100.0);
        assert_eq!(ui.tree.can_scroll(scroll), [true, true]);
        assert_eq!(ui.tree.style(overflow).unwrap().opacity, 1.0);
        assert_eq!(ui.tree.transform(overflow).unwrap().translate, [10.0, 0.0]);
        assert_eq!(ui.tree.style(content).unwrap().opacity, progress);
        let style = ui.tree.style(header).unwrap();
        assert_eq!(style.opacity, progress);
        assert_eq!(
            style.background,
            Color::from_linear(progress, progress, progress, 1.0)
        );
        let transform = ui.tree.transform(header).unwrap();
        assert_eq!(transform.translate, [10.0, -24.0 * progress]);
        assert_eq!(transform.scale, [1.0 + progress; 2]);
        let style = ui.tree.style(fade).unwrap();
        assert_eq!(style.blend_mode, BlendMode::DstIn);
        let gradient = style.decoration.unwrap().gradient.unwrap();
        assert!(gradient.stops().iter().map(|stop| stop.color.a).eq([
            1.0 - progress,
            1.0,
            1.0,
            progress
        ]));
        if progress == 0.5 {
            assert!(ui.draw_list.commands().iter().any(|command| matches!(
                command,
                DrawCmd::PushLayer {
                    blend_mode: BlendMode::DstIn,
                    ..
                }
            )));
        }
    }

    ui.tree.track_layout_solves(true);
    let allocations = allocation_counter::measure(|| {
        for tick in 1..=240 {
            assert!(
                ui.tree
                    .set_scroll_offset(scroll, [100.0, (tick % 199) as f32])
            );
            ui.frame(&mut mount, 100.0);
        }
    });
    assert_eq!(ui.tree.layout_solve_count(), 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
    for _ in 0..3 {
        let idle = ui.frame(&mut mount, 100.0);
        assert_eq!(idle.wake, WakeDemand::Parked);
        assert!(!idle.repainted);
    }

    // Layout publishes a new extent while keeping the physical offset fixed.
    assert!(ui.tree.set_scroll_offset(scroll, [100.0, 50.0]));
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.style(header).unwrap().opacity, 0.25);
    ui.frame(&mut mount, 200.0);
    assert_eq!(ui.tree.scroll_offset(scroll), [100.0, 50.0]);
    assert_eq!(ui.tree.style(header).unwrap().opacity, 0.5);
    ui.frame(&mut mount, 300.0);
    assert_eq!(ui.tree.scroll_progress(scroll), [0.5, 0.0]);
    assert_eq!(ui.tree.can_scroll(scroll), [true, false]);
    assert_eq!(ui.tree.style(header).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.style(overflow).unwrap().opacity, 0.0);
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.scroll_offset(scroll)[1], 0.0);
    assert_eq!(ui.tree.style(overflow).unwrap().opacity, 1.0);
}

#[test]
fn nearest_scope_excludes_outer_ancestors_and_nested_descendants() {
    let mut ui = Surface::default();
    let mut mount = app(r#"@fret(1)
export component Main() {
    scroll_view &outer(axis: .both, w: 100px, h: 100px) {
        stack(w: 300px, h: 300px) {
            stack(w: 100px, h: 100px) @scroll_scope {
                stack(w: 100px, h: 100px) @scroll_scope {
                    scroll_view &nested(axis: .x, w: 100px, h: 100px) { frame(w: 300px, h: 100px) }
                    frame &nested_chrome(opacity: scroll.progress_x)
                }
                scroll_view &inner(axis: .y, w: 100px, h: 100px) {
                    frame(w: 100px, h: 300px)
                }
                frame &chrome(opacity: scroll.can_scroll_y ? 0.25 + scroll.progress_y : 0.0)
            }
            stack @scroll_scope { frame &empty(opacity: scroll.can_scroll_x ? 1.0 : 0.0) }
        }
    }
}
"#)
    .mount("Main", &mut ui.tree, &mut ui.store, Default::default())
    .unwrap();
    let [outer, nested, inner, nested_chrome, chrome, empty] = [
        "outer",
        "nested",
        "inner",
        "nested_chrome",
        "chrome",
        "empty",
    ]
    .map(|name| mount.named_node(name).unwrap());
    ui.frame(&mut mount, 100.0);
    assert!(ui.tree.set_scroll_offset(outer, [50.0, 50.0]));
    assert!(ui.tree.set_scroll_offset(nested, [150.0, 0.0]));
    assert!(ui.tree.set_scroll_offset(inner, [0.0, 100.0]));
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.style(chrome).unwrap().opacity, 0.75);
    assert_eq!(ui.tree.style(nested_chrome).unwrap().opacity, 0.75);
    assert_eq!(ui.tree.style(empty).unwrap().opacity, 0.0);

    ui.tree.set_control_hidden(inner, true);
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.style(chrome).unwrap().opacity, 0.0);
    assert_eq!(ui.tree.style(nested_chrome).unwrap().opacity, 0.75);
}

#[test]
fn scroll_scope_selects_the_first_live_host_and_stops_at_portals() {
    let source = r#"@fret(1)
extern readonly first: Bool
extern readonly second: Bool
export component Main() {
    stack &scope(w: 100px, h: 100px) @scroll_scope() @portal_host(space: .local, clip: .panel, modal: .local) {
        if first {
            scroll_view &first_view(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        }
        if second {
            frame &second_view(overflow_y: .scroll, w: 100px, h: 100px, opacity: scroll.progress_y) {
                frame(w: 100px, h: 300px)
            }
        }
        frame &indicator(opacity: scroll.progress_y)
        frame &portal(opacity: scroll.progress_y) @portal(to: &scope)
    }
}
"#;
    let mut ui = Surface::default();
    let paths = [ui.store.path("first"), ui.store.path("second")];
    for path in paths {
        assert!(ui.store.set(path, UiValue::Bool(true)));
    }
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = app(source)
        .mount("Main", &mut ui.tree, &mut ui.store, options)
        .unwrap();
    let indicator = mount.named_node("indicator").unwrap();
    let portal = mount.named_node("portal").unwrap();
    let first = mount.named_node("first_view").unwrap();
    let second = mount.named_node("second_view").unwrap();
    ui.frame(&mut mount, 100.0);
    assert!(ui.tree.set_scroll_offset(first, [0.0, 50.0]));
    assert!(ui.tree.set_scroll_offset(second, [0.0, 150.0]));
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.25);
    assert_eq!(ui.tree.style(second).unwrap().opacity, 0.75);
    assert_eq!(ui.tree.style(portal).unwrap().opacity, 0.0);

    let replacement = app(&source.replace(
        "&indicator(opacity: scroll.progress_y)",
        "&indicator(opacity: scroll.progress_y, bg: #fff)",
    ));
    mount
        .reload(&replacement, "Main", &mut ui.tree, &mut ui.store, options)
        .unwrap();
    ui.frame(&mut mount, 100.0);
    assert_eq!(mount.named_node("indicator"), Some(indicator));
    assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.25);

    assert!(ui.store.set(paths[0], UiValue::Bool(false)));
    ui.frame(&mut mount, 100.0);
    assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.75);
    assert_eq!(ui.tree.style(portal).unwrap().opacity, 0.0);

    assert!(ui.store.set(paths[1], UiValue::Bool(false)));
    ui.frame(&mut mount, 100.0);
    assert!(mount.named_node("second_view").is_none());
    assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.0);
}

#[test]
fn presentation_reload_invalidates_scroll_cached_constants() {
    let source = r#"@fret(1)
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        scroll_view &scroll(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        frame &indicator(w: 20px, h: 20px, opacity: scroll.progress_y, scale: 1.0)
    }
}
"#;
    let replacement = app(&source.replace("scale: 1.0", "scale: 2.0"));
    for streaming in [false, true] {
        let mut ui = Surface::default();
        let options = BundleMountOptions::default();
        let mut mount = app(source)
            .mount("Main", &mut ui.tree, &mut ui.store, options)
            .unwrap();
        let scroll = mount.named_node("scroll").unwrap();
        let indicator = mount.named_node("indicator").unwrap();
        ui.frame(&mut mount, 100.0);
        assert!(ui.tree.set_scroll_offset(scroll, [0.0, 50.0]));
        mount
            .flush_scroll_progress(&mut ui.tree, &ui.store)
            .unwrap();
        assert_eq!(ui.tree.visual_bounds(indicator).unwrap().width, 20.0);
        let revision = ui.tree.settled_layout_revision();

        if streaming {
            mount
                .reload_streaming(&replacement, "Main", &mut ui.tree, &mut ui.store, options)
                .unwrap();
        } else {
            mount
                .reload(&replacement, "Main", &mut ui.tree, &mut ui.store, options)
                .unwrap();
        }
        assert_eq!(mount.named_node("indicator"), Some(indicator));
        assert_eq!(ui.tree.visual_bounds(indicator).unwrap().width, 40.0);
        assert!(ui.tree.set_scroll_offset(scroll, [0.0, 150.0]));
        mount
            .flush_scroll_progress(&mut ui.tree, &ui.store)
            .unwrap();
        assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.75);
        assert_eq!(ui.tree.visual_bounds(indicator).unwrap().width, 40.0);
        assert_eq!(ui.tree.settled_layout_revision(), revision);
    }
}

#[test]
fn scroll_scope_prunes_controller_hidden_subtrees() {
    let mut ui = Surface::default();
    let mut mount = app(r#"@fret(1)
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        stack &page(w: 100px, h: 100px) {
            scroll_view &first(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        }
        scroll_view &second(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        frame &indicator(opacity: scroll.progress_y)
    }
}
"#)
    .mount(
        "Main",
        &mut ui.tree,
        &mut ui.store,
        BundleMountOptions::default(),
    )
    .unwrap();
    let [page, first, second, indicator] =
        ["page", "first", "second", "indicator"].map(|name| mount.named_node(name).unwrap());
    ui.frame(&mut mount, 100.0);
    assert!(ui.tree.set_scroll_offset(second, [0.0, 150.0]));
    for hidden in [first, page] {
        let _ = ui.tree.set_scroll_offset(first, [0.0, 50.0]);
        ui.frame(&mut mount, 100.0);
        assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.25);
        ui.tree.set_control_hidden(hidden, true);
        ui.frame(&mut mount, 100.0);
        assert_eq!(ui.tree.style(indicator).unwrap().opacity, 0.75);
        ui.tree.set_control_hidden(hidden, false);
        ui.frame(&mut mount, 100.0);
    }
}

#[test]
fn axis_changes_reach_only_their_readers_and_caller_guards_restore_the_base_style() {
    let source = r#"@fret(1)
component Chrome() {
    frame(w: 50px, h: 10px, opacity: 0.25) as export part surface: Skin<Paint>
}
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        scroll_view &scroll(axis: .both, w: 100px, h: 100px) { frame(w: 300px, h: 300px) }
        Chrome &chrome() {
            override part surface {
                when scroll.progress_y > 0.25 { opacity: scroll.progress_y }
            }
        }
        frame &horizontal(opacity: scroll.progress_x)
    }
}
"#;
    let mut ui = Surface::default();
    let mut mount = app(source)
        .mount("Main", &mut ui.tree, &mut ui.store, Default::default())
        .unwrap();
    let [scroll, chrome, horizontal] =
        ["scroll", "chrome", "horizontal"].map(|name| mount.named_node(name).unwrap());
    ui.frame(&mut mount, 100.0);
    mount
        .inspect_style(&mut ui.tree, &ui.store, Some(horizontal))
        .unwrap();
    for (offset, expected) in [
        ([0.0, 100.0], [0.5, 0.0]),
        ([100.0, 100.0], [0.5, 0.5]),
        ([100.0, 0.0], [0.25, 0.5]),
    ] {
        assert!(ui.tree.set_scroll_offset(scroll, offset));
        ui.frame(&mut mount, 100.0);
        assert_eq!(mount.last_flush_node_count(), 1);
        assert_eq!(
            [chrome, horizontal].map(|node| ui.tree.style(node).unwrap().opacity),
            expected
        );
        assert_eq!(
            mount.active_property(&ui.store, horizontal, "opacity"),
            Some(&UiValue::F64(f64::from(expected[1])))
        );
    }
}

#[test]
fn semantic_and_manual_geometry_changes_rebind_before_layout() {
    use fret_core::semantics::{SemanticsFlags, SemanticsNode};
    let mut ui = Surface::default();
    let mut mount = app(r#"@fret(1)
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        stack &page(w: 100px, h: 100px) {
            scroll_view &first(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        }
        scroll_view &second(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 100px) }
        frame &indicator(opacity: scroll.can_scroll_y ? 0.25 + scroll.progress_y : 0.0)
    }
}
"#)
    .mount("Main", &mut ui.tree, &mut ui.store, Default::default())
    .unwrap();
    let [page, first, indicator] =
        ["page", "first", "indicator"].map(|name| mount.named_node(name).unwrap());
    ui.frame(&mut mount, 100.0);
    ui.tree.track_layout_solves(true);
    assert!(ui.tree.set_scroll_offset(first, [0.0, 50.0]));
    let mut check = |tree: &mut UiTree, expected| {
        mount.flush_scroll_progress(tree, &ui.store).unwrap();
        assert_eq!(tree.style(indicator).unwrap().opacity, expected);
        assert_eq!(tree.layout_solve_count(), 0);
    };
    check(&mut ui.tree, 0.5);
    for hidden in [first, page] {
        ui.tree
            .node_mut(hidden)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|node| node.flags.insert(SemanticsFlags::HIDDEN)),
            ))
            .unwrap();
        check(&mut ui.tree, 0.0);
        ui.tree
            .node_mut(hidden)
            .unwrap()
            .set_semantics(None)
            .unwrap();
        check(&mut ui.tree, 0.5);
    }
    let bounds = ui.tree.bounds(first).unwrap();
    for (height, expected) in [(90.0, 0.0), (bounds.height, 0.5)] {
        ui.tree
            .node_mut(first)
            .unwrap()
            .set_bounds(fret_render::Rect { height, ..bounds })
            .unwrap();
        check(&mut ui.tree, expected);
    }
    ui.tree.park_layer(page).unwrap();
    check(&mut ui.tree, 0.0);
    ui.tree.unregister_layer(page);
    check(&mut ui.tree, 0.5);
}

#[test]
fn deep_scope_and_spilled_readers_reuse_storage_when_the_host_disappears() {
    let source = format!(
        "@fret(1)\nexport component Main() {{ stack(@scroll_scope, w: 100px, h: 100px) {{ {} scroll_view &host(axis: .y, w: 100px, h: 100px) {{ frame(w: 100px, h: 300px) }} {} {} }} }}",
        "stack(w: 100px, h: 100px) { ".repeat(20),
        " }".repeat(20),
        "frame(w: 10px, h: 10px, opacity: scroll.can_scroll_y ? 1.0 : 0.0)\n".repeat(4)
    );
    let mut ui = Surface::default();
    let mut mount = app(&source)
        .mount("Main", &mut ui.tree, &mut ui.store, Default::default())
        .unwrap();
    let host = mount.named_node("host").unwrap();
    ui.frame(&mut mount, 100.0);
    assert!(ui.tree.can_scroll(host)[1]);
    let mut cycle = || {
        for hidden in [true, false] {
            ui.tree.set_control_hidden(host, hidden);
            mount
                .flush_scroll_progress(&mut ui.tree, &ui.store)
                .unwrap();
        }
    };
    cycle();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            cycle();
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}
