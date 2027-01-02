use super::*;

fn studio() -> DopesheetWeb {
    let mut web = DopesheetWeb::new(
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf"),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"),
        false,
        false,
    )
    .unwrap();
    settle(&mut web);
    web
}

fn settle(web: &mut DopesheetWeb) {
    for _ in 0..60 {
        if web.tick((web.epoch + 1) as f64 * 20.).unwrap().is_none() {
            return;
        }
    }
    panic!("timeline did not park");
}

#[test]
fn mounts_studio() {
    let web = studio();
    assert_eq!(web.snapshot().mode, "split");
    assert!(!web.ui.list.icons().is_empty());
}

#[test]
fn rasterizes_camera_rig_and_crossfades() -> Result<()> {
    let web = studio();
    let mut cpu = crate::frame::CpuFrame::default();
    assert!(cpu.render(&mut web.frame())?.unwrap() > 100);
    if let Some(path) = std::env::var_os("FRET_DOPESHEET_WEB_PNG") {
        let [width, height] = web.size.pixels;
        let mut encoder = png::Encoder::new(
            std::io::BufWriter::new(std::fs::File::create(path)?),
            width,
            height,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&cpu.pixels)?;
    }
    let snapshot = web.app.session.snapshot();
    assert_eq!(snapshot.markers.len(), 2);
    assert_eq!(snapshot.clips.len(), 3);
    assert_eq!(snapshot.crossfades.len(), 2);
    Ok(())
}

fn canvas(web: &DopesheetWeb) -> Rect {
    web.ui
        .tree
        .visual_bounds(web.app.panes[0].target.node())
        .unwrap()
}
fn send(web: &mut DopesheetWeb, kind: &str, [x, y]: [f32; 2]) {
    web.pointer(kind, "mouse", 1, 0, &[x, y, 0., 0.], 0)
        .unwrap();
}
fn drag(web: &mut DopesheetWeb, from: [f32; 2], to: [f32; 2]) {
    let r = canvas(web);
    let local = |p: [f32; 2]| [p[0] + r.x, p[1] + r.y];
    send(web, "pointerdown", local(from));
    send(web, "pointermove", local(to));
    send(web, "pointerup", local(to));
    settle(web);
}
fn first_key(web: &DopesheetWeb) -> [f32; 2] {
    let k = web.app.session.snapshot().dopesheet_keys[0];
    [k.x_px, k.row_y_px]
}

#[test]
fn key_drag_history_and_marquee() {
    let mut web = studio();
    let [x, y] = first_key(&web);
    drag(&mut web, [x, y], [x + 48., y]);
    assert_eq!(web.snapshot().selected, 1);
    assert!(first_key(&web)[0] > x + 30.);
    assert!(web.key_down("z", "KeyZ", 2, false).unwrap());
    settle(&mut web);
    assert_eq!(first_key(&web), [x, y]);
    assert!(web.key_down("Z", "KeyZ", 9, false).unwrap());
    settle(&mut web);
    assert!(first_key(&web)[0] > x + 30.);
    drag(&mut web, [x - 24., y - 9.], [x + 80., y + 60.]);
    assert!(web.snapshot().selected >= 3);
}

#[test]
fn curve_handles_follow_selected_key_and_undo() {
    let mut web = studio();
    let [x, y] = first_key(&web);
    drag(&mut web, [x, y], [x, y]);
    web.set_mode("curve").unwrap();
    settle(&mut web);
    let h = web
        .app
        .session
        .snapshot()
        .interaction
        .tangent_handles
        .iter()
        .find(|h| h.handle_px[0] > h.knot_px[0])
        .copied()
        .unwrap();
    let key = |w: &DopesheetWeb| {
        w.app
            .session
            .doc()
            .curve_track(h.track_id)
            .unwrap()
            .key(h.key_id)
            .unwrap()
    };
    let before = key(&web);
    let [x, y] = h.handle_px;
    drag(&mut web, [x, y], [x + 12., y - 25.]);
    assert_ne!(before.tangent, key(&web).tangent);
    web.command("undo").unwrap();
    assert_eq!(key(&web), before);
}

#[test]
fn ruler_seek_and_transport_keep_raw_frame_time() {
    let mut web = studio();
    let width = canvas(&web).width;
    drag(&mut web, [100., 10.], [width / 2., 10.]);
    let seconds = |w: &DopesheetWeb| w.app.session.playhead().to_f64() / SECOND as f64;
    let start = seconds(&web);
    assert!((start - 2.5).abs() < 0.02);
    let play = web.ui.tree.find_by_key(web.ui.root, "ds_play").unwrap();
    let r = web.ui.tree.visual_bounds(play).unwrap();
    let point = [r.x + r.width * 0.5, r.y + r.height * 0.5];
    for kind in ["pointerdown", "pointerup"] {
        send(&mut web, kind, point);
    }
    assert!(web.snapshot().playing);
    for i in 0..=10 {
        let raf = 12000. + 20. * f64::from(i);
        web.sync_clock(raf + 19.);
        assert_eq!(web.tick(raf).unwrap(), Some(0.));
    }
    assert!((seconds(&web) - start - 0.2).abs() < 0.00001);
    web.sync_clock(12500.);
    web.tick(12400.).unwrap();
    assert!((seconds(&web) - start - 0.4).abs() < 0.00001);
    web.tick(12399.).unwrap();
    assert!((seconds(&web) - start - 0.4).abs() < 0.00001);
    web.command("play").unwrap();
    assert!(!web.snapshot().playing);
    web.command("once").unwrap();
    web.command("free").unwrap();
    assert!(!web.snapshot().looping && !web.snapshot().snapping);
    web.command("loop").unwrap();
    web.command("snap").unwrap();
    assert!(web.snapshot().looping && web.snapshot().snapping);
}

#[test]
fn shortcuts_modes_and_zoom_survive_resize() {
    let mut web = studio();
    web.window_focus(true).unwrap();
    for (key, mode) in [("1", "sheet"), ("2", "curve"), ("3", "split")] {
        assert!(web.key_down(key, &format!("Digit{key}"), 0, false).unwrap());
        settle(&mut web);
        assert_eq!(web.snapshot().mode, mode);
        assert_eq!(web.snapshot().visible_curves == 0, mode == "sheet");
    }
    web.resize(680., 640., 2.);
    settle(&mut web);
    let r = canvas(&web);
    assert_eq!(web.app.session.viewport().canvas_px, (r.width, r.height));
    let before = web.app.session.viewport().time_spanned;
    assert!(web.wheel(r.x + 90., r.y + 80., 0., 40., 0).unwrap());
    // Discrete wheel input drives ViewportAnimator smoothly via advance_frame_into.
    assert!(web.app.session.needs_tick());
    settle(&mut web);
    let zoom = web.app.session.viewport().time_spanned;
    assert!(zoom < before);
    assert!(web.pinch(r.x + 90., r.y + 80., 0.1, "move").unwrap());
    assert!(web.app.session.viewport().time_spanned < zoom);
    assert!(web.key_down(" ", "Space", 0, false).unwrap());
    assert!(web.snapshot().playing);
}

#[test]
fn attached_materials_invalidate_reused_ids_and_cpu_fallback() {
    use fret_render::{DrawCmd, MaterialId};
    let mut web = studio();
    let [x, y] = first_key(&web);
    drag(&mut web, [x, y], [x + 40., y]);
    let committed = first_key(&web);
    let materials = CanvasMaterials::default()
        .with_segment(MaterialId(1))
        .with_curve(MaterialId(2));
    let has = |web: &DopesheetWeb, id| {
        web.ui.list.commands().iter().any(
            |cmd| matches!(cmd, DrawCmd::CustomMaterial { material, .. } if *material == MaterialId(id)),
        )
    };
    for generation in 1..=2 {
        web.attach(materials);
        settle(&mut web);
        assert_eq!(web.app.panes[0].renderer.gpu.generation, generation);
        assert_eq!(web.snapshot().custom_materials, 2);
        assert!(has(&web, 1) && has(&web, 2));
    }
    web.attach(CanvasMaterials::default());
    settle(&mut web);
    assert_eq!(web.app.panes[0].renderer.gpu.generation, 3);
    assert_eq!(web.snapshot().backend, "Canvas2D");
    assert!(!has(&web, 1) && !has(&web, 2));
    assert_eq!(first_key(&web), committed);
    assert_eq!(web.snapshot().selected, 1);
    web.command("undo").unwrap();
    assert_eq!(first_key(&web), [x, y]);
}

#[test]
fn themes_repaint_both_chrome_and_canvas() {
    let mut web = studio();
    let mut cpu = crate::frame::CpuFrame::default();
    let mut previous = None;
    for theme in ["light", "contrast", "dark"] {
        web.set_theme(theme).unwrap();
        settle(&mut web);
        assert_eq!(web.snapshot().theme, theme);
        cpu.render(&mut web.frame()).unwrap().unwrap();
        let pixel = |x: usize, y: usize| cpu.pixels.as_chunks::<4>().0[y * 1440 + x];
        let colors = (pixel(1380, 16), pixel(1425, 360));
        if let Some((bar, grid)) = previous {
            assert_ne!(colors.0, bar);
            assert_ne!(colors.1, grid);
        }
        previous = Some(colors);
    }
}

#[test]
fn dense_preset_switches_between_native_envelopes_and_editable_keys_on_resize() {
    let mut session = scene::session(true, (80., 400.)).unwrap();
    let narrow = session.snapshot();
    assert!(!narrow.m4_spans.is_empty());
    assert!(narrow.m4_strips.is_empty() && narrow.m4_points.is_empty());
    assert!(narrow.graph_keys.is_empty());
    session.set_viewport_size(1200., 400.).unwrap();
    session.rebuild_snapshot().unwrap();
    let wide = session.snapshot();
    assert_eq!(wide.graph_keys.len(), 10_000);
    assert!(wide.m4_spans.is_empty());
}

#[test]
fn dense_preset_publishes_ten_thousand_editable_keys() {
    let mut web = studio();
    web.set_preset("dense").unwrap();
    settle(&mut web);
    assert_eq!(web.snapshot().mode, "curve");
    assert_eq!(web.app.session.snapshot().graph_keys.len(), 10_000);
    assert!(web.snapshot().visible_curves >= 9_950);
    let mut cpu = crate::frame::CpuFrame::default();
    assert!(cpu.render(&mut web.frame()).unwrap().unwrap() > 10_000);
    web.attach(
        CanvasMaterials::default()
            .with_segment(fret_render::MaterialId(1))
            .with_curve(fret_render::MaterialId(2)),
    );
    settle(&mut web);
    let instances = web
        .ui
        .list
        .commands()
        .iter()
        .filter(|cmd| {
            matches!(
                cmd,
                fret_render::DrawCmd::CustomMaterial {
                    material: fret_render::MaterialId(2),
                    ..
                }
            )
        })
        .count();
    assert!(instances >= 9_950, "{instances} curve instances");
    web.set_preset("camera").unwrap();
    settle(&mut web);
    assert_eq!(web.snapshot().mode, "split");
    assert_eq!(web.app.session.snapshot().graph_keys.len(), 56);
}

#[test]
fn blur_rolls_back_in_flight_drag_and_releases_capture() {
    let mut web = studio();
    let [x, y] = first_key(&web);
    let r = canvas(&web);
    send(&mut web, "pointerdown", [r.x + x, r.y + y]);
    web.tick(200.).unwrap();
    send(&mut web, "pointermove", [r.x + x + 40., r.y + y]);
    web.tick(220.).unwrap();
    assert!(web.app.gesture.is_some());
    assert!(first_key(&web)[0] > x + 20.);
    web.window_focus(false).unwrap();
    settle(&mut web);
    assert!(web.app.gesture.is_none());
    assert_eq!(first_key(&web), [x, y]);
    assert!(!web.app.session.can_undo());
}

#[test]
fn seeking_while_playing_resets_raf_baseline() {
    let mut web = studio();
    let r = canvas(&web);
    let seconds = |w: &DopesheetWeb| w.app.session.playhead().to_f64() / SECOND as f64;
    web.command("play").unwrap();
    assert!(web.snapshot().playing);
    web.tick(12_000.).unwrap();
    web.tick(12_020.).unwrap();

    // Seek directly on the ruler while playback is active.
    let target_x = r.x + r.width * 0.5;
    let ruler_y = r.y + 10.;
    send(&mut web, "pointerdown", [target_x, ruler_y]);
    send(&mut web, "pointerup", [target_x, ruler_y]);
    assert!(web.snapshot().playing);
    let seeked = seconds(&web);
    assert!((seeked - 2.5).abs() < 0.02);

    // First RAF after seeking re-anchors the clock instead of jumping by pre-seek elapsed time.
    web.tick(12_100.).unwrap();
    assert!((seconds(&web) - seeked).abs() < 1e-6);

    // Subsequent RAF advances cleanly from the seeked playhead.
    web.tick(12_120.).unwrap();
    assert!((seconds(&web) - seeked - 0.02).abs() < 1e-5);
}

#[test]
fn programmatic_seek_to_the_same_tick_discards_elapsed_transport_time() {
    let mut web = studio();
    web.command("play").unwrap();
    web.tick(1000.).unwrap();
    web.tick(1010.).unwrap();
    let position = web.app.session.playhead();
    web.app.session.set_playhead(position);
    web.tick(2410.).unwrap();
    assert_eq!(web.app.session.playhead(), position);
    web.tick(2420.).unwrap();
    assert!(web.app.session.playhead() > position);
}

#[test]
fn v07_studio_scene_rig_motion_cues_and_toolbar_controls() {
    let mut web = studio();
    let snap = web.app.session.snapshot();
    assert!(!snap.ruler_markers.is_empty());
    assert_eq!(snap.discrete_spans.len(), 3);
    assert!(
        snap.clips
            .iter()
            .all(|c| c.fade_in.is_some() && c.fade_out.is_some())
    );
    assert!(!web.ui.list.glyphs().is_empty());

    // Live Rig Preview motion leases update when playhead moves.
    let reticle = web.app.panes[0].mount.named_node("rig_reticle").unwrap();
    assert!(
        web.ui
            .tree
            .motion_sample_leased(reticle, MotionProperty::Rotation)
    );
    let before = web
        .ui
        .tree
        .motion_sample(reticle, MotionProperty::Rotation)
        .unwrap()[0];
    web.app.session.set_playhead(Tick(SECOND * 2));
    settle(&mut web);
    let after = web
        .ui
        .tree
        .motion_sample(reticle, MotionProperty::Rotation)
        .unwrap()[0];
    assert_ne!(before, after);

    // 0.7.0 toolbar commands publish via DopesheetMount.
    for expected in ["razor", "slip", "select"] {
        web.command("tool_cycle").unwrap();
        settle(&mut web);
        let p = web.ui.store.find_path("ds.tool_mode").unwrap();
        assert_eq!(
            web.ui.store.get(p).and_then(UiValue::as_str),
            Some(expected)
        );
    }
    web.command("ghost_on").unwrap();
    settle(&mut web);
    let ghost = web.ui.store.find_path("ds.ghost_curves_visible").unwrap();
    assert_eq!(web.ui.store.get(ghost), Some(&UiValue::Bool(true)));
    for expected in ["frames", "smpte", "seconds"] {
        web.command("ruler_cycle").unwrap();
        settle(&mut web);
        let p = web.ui.store.find_path("ds.ruler_mode").unwrap();
        assert_eq!(
            web.ui.store.get(p).and_then(UiValue::as_str),
            Some(expected)
        );
    }

    // Playback cue dispatch crosses discrete/marker events and projects cue badge.
    web.app.session.set_playhead(Tick(SECOND * 14 / 10));
    web.command("play").unwrap();
    web.tick(5000.).unwrap();
    web.tick(5500.).unwrap();
    web.command("play").unwrap();
    settle(&mut web);
    let count_p = web.ui.store.find_path("ds.cue_count").unwrap();
    assert!(
        web.ui
            .store
            .get(count_p)
            .and_then(UiValue::as_i64)
            .unwrap_or(0)
            > 0
    );
}

#[test]
fn v08_web_dual_ruler_sticky_rows_time_extend_and_work_range() {
    use dopesheet::{AutoKeyMode, RetimePivotMode, TimeExtendSide};

    let mut web = studio();
    let curves: Vec<_> = web
        .app
        .session
        .doc()
        .tracks()
        .filter_map(|(id, entry)| matches!(entry.kind(), TrackKind::Curve(_)).then_some(id))
        .collect();
    assert!(web.app.session.toggle_pin_row(curves[3]).unwrap());
    assert!(
        web.app
            .session
            .set_secondary_ruler_mode(Some(RulerMode::Frames))
            .unwrap()
    );
    web.app
        .session
        .set_auto_key_mode(AutoKeyMode::InsertOrReplace)
        .unwrap();
    web.app
        .session
        .set_retime_pivot_mode(RetimePivotMode::Playhead)
        .unwrap();
    web.app.refresh(0).unwrap();
    settle(&mut web);

    let read_str = |w: &DopesheetWeb, path: &str| {
        w.ui.store
            .find_path(path)
            .and_then(|p| w.ui.store.get(p))
            .and_then(UiValue::as_str)
            .map(str::to_owned)
    };
    assert_eq!(
        read_str(&web, "ds.secondary_ruler_mode").as_deref(),
        Some("frames")
    );
    assert_eq!(
        read_str(&web, "ds.auto_key_mode").as_deref(),
        Some("insert_or_replace")
    );
    assert_eq!(
        read_str(&web, "ds.retime_pivot_mode").as_deref(),
        Some("playhead")
    );
    let pinned_h = web
        .ui
        .store
        .find_path("ds.pinned_rows_height_px")
        .and_then(|p| web.ui.store.get(p))
        .and_then(UiValue::as_f64)
        .unwrap_or(0.0);
    assert!(pinned_h > 0.0);

    // Live TimeExtend + CPU rasterization with dual ruler + sticky band.
    assert!(
        web.app
            .session
            .begin_time_extend(TimeExtendSide::Right, Tick(SECOND * 2))
            .unwrap()
    );
    assert!(web.app.session.update_time_extend(SECOND / 5).unwrap());
    web.app.refresh(0).unwrap();
    settle(&mut web);
    let mut cpu = crate::frame::CpuFrame::default();
    assert!(cpu.render(&mut web.frame()).unwrap().unwrap() > 100);
    assert!(web.app.session.cancel_time_extend().unwrap());
}
