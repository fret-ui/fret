use super::*;
use dispatch::winit_cursor_query;
use fret_dockspace::PanePlacement;
use fret_render::Rect;

fn pane() -> PanePlacement {
    PanePlacement {
        surface: dockspace::SurfaceId::const_new::<1>(),
        item: dockspace::ItemId::const_new::<1>(),
        layout_bounds: Rect::new(40., 20., 60., 60.),
        clip: Rect::new(48., 28., 44., 40.),
    }
}

fn mapping(dpi: f32, scale: f32) -> SurfaceMapping {
    SurfaceMapping::new(
        [300., 200.],
        Rect::new(8., 12., 80. * scale, 60. * scale),
        dpi,
        scale,
        [0.; 4],
    )
}

#[test]
fn winit_cursor_intersects_pane_and_letterbox_before_dpi_conversion() {
    let mut cache = ImeCache::default();
    // The pane clips the left and top. The content edge clips the right.
    let query = ImeQuery {
        node: NodeId::default(),
        purpose: ImePurpose::Normal,
        cursor_area: Rect::new(4., 4., 40., 30.),
        clipped: false,
        marked_range_utf16: None,
    };
    for (dpi, scale) in [(1., 1.), (1.25, 1.25), (1.5, 1.5), (2., 2.), (1.25, 2.)] {
        let map = mapping(dpi, scale);
        let clipped = winit_cursor_query(query.clone(), map, Some(pane()));
        assert!(!clipped.clipped);
        let physical = [
            8. + 48. * scale,
            12. + 28. * scale,
            32. * scale,
            26. * scale,
        ];
        let expected = physical.map(|px| f64::from(px) / f64::from(dpi));
        let mut updates = Vec::new();
        for _ in 0..2 {
            cache.sync_for_window(Some(clipped.clone()), map, |update| {
                updates.push(update);
                true
            });
        }
        assert_eq!(
            updates,
            [if dpi == 1. {
                ImeUpdate::Enable(expected)
            } else {
                ImeUpdate::CursorArea(expected)
            }]
        );
    }
}

#[test]
fn winit_cursor_matches_desktop_bounds_at_content_and_pane_edges() {
    for scale in [1., 1.25, 1.5, 2.] {
        let map = mapping(scale, scale);
        for placement in [None, Some(pane())] {
            for cursor_area in [
                Rect::new(4., 4., 40., 30.),
                Rect::new(16., 12., 0., 10.),
                Rect::new(32., 36., 12., 12.),
                Rect::new(79., 58., 6., 20.),
                Rect::new(2., 1., 6., 12.),
                Rect::new(80., 0., 1., 12.),
            ] {
                let query = ImeQuery {
                    node: NodeId::default(),
                    purpose: ImePurpose::Normal,
                    cursor_area,
                    clipped: false,
                    marked_range_utf16: None,
                };
                let clipped = winit_cursor_query(query, map, placement);
                let visible = (!clipped.clipped).then(|| map.physical_rect(clipped.cursor_area));
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                assert_eq!(
                    visible,
                    desktop::DesktopLayout::new(map, placement)
                        .bounds(cursor_area)
                        .map(|(rect, _)| rect)
                );
                if let Some(rect) = visible {
                    assert_eq!(rect.intersection(map.physical_content_rect()), Some(rect));
                    if let Some(pane) = placement {
                        assert_eq!(rect.intersection(map.physical_rect(pane.clip)), Some(rect));
                    }
                }
            }
        }
    }
}

#[test]
fn winit_pane_occlusion_retains_preedit_and_republishes_on_reveal() {
    let (mut ui, mut text, [node, _]) = editors_with_text("");
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    let stamp = enable(&mut cache, &mut ui);
    let event = Ime::Preedit("ni".into(), None);
    assert_eq!(cache.admit_event(SURFACE, &ui, &event), Some(stamp));
    #[cfg(target_os = "linux")]
    let packet = cache.linux_input(stamp, event).unwrap();
    #[cfg(not(target_os = "linux"))]
    let packet = ime_input(event).unwrap();
    assert_eq!(
        stamp.apply_ime_input(&mut ui, &mut (), &mut text, &packet, &[]),
        Some(TextInputOutcome::Applied)
    );
    #[cfg(target_os = "linux")]
    assert!(cache.accept_linux_revision(stamp, &ui));
    let composing = cache.stamp(SURFACE, &ui).unwrap();
    let mark = ui.tree.marked_range_utf16(node).unwrap();
    let platform = FakeWindow::default();
    let map = mapping(1.5, 1.5);
    let publish = |cache: &mut ImeCache, y, clipped| {
        let query = ImeQuery {
            node,
            purpose: ImePurpose::Normal,
            cursor_area: Rect::new(10., y, 2., 12.),
            clipped,
            marked_range_utf16: Some(mark),
        };
        cache.settle_target(
            Some((SURFACE, &ui)),
            Some(winit_cursor_query(query, map, Some(pane()))),
            map,
            &platform,
        );
        assert_eq!(cache.stamp(SURFACE, &ui), Some(composing));
        assert_eq!(ui.tree.marked_range_utf16(node), Some(mark));
        assert!(cache.handoff.is_active());
        platform.ime.take()
    };
    let visible = publish(&mut cache, 4., false);
    assert!(visible.contains(&ImeUpdate::CursorArea([83. / 1.5, 36., 2., 8.])));
    assert!(publish(&mut cache, -10., false).is_empty());
    assert!(publish(&mut cache, 4., true).is_empty());
    assert_eq!(
        publish(&mut cache, 4., false),
        [ImeUpdate::CursorArea([83. / 1.5, 36., 2., 8.])]
    );
}

#[test]
fn empty_surrounding_delete_allows_commit_with_or_without_a_publication() {
    for published in [false, true] {
        let (mut ui, mut text, [node, _]) = editors_with_text("");
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        let stamp = enable(&mut cache, &mut ui);
        if !published {
            cache.surrounding = None;
            #[cfg(target_os = "linux")]
            cache.linux.enable(stamp, Default::default());
        }
        #[cfg(target_os = "linux")]
        cache.linux_input(stamp, Ime::Enabled);
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 0, 0)
                .is_none()
        );
        assert_eq!(cache.surrounding.is_some(), published);
        let commit = Ime::Commit("文".into());
        assert_eq!(cache.admit_event(SURFACE, &ui, &commit), Some(stamp));
        #[cfg(target_os = "linux")]
        let packet = cache.linux_input(stamp, commit).unwrap();
        #[cfg(not(target_os = "linux"))]
        let packet = ime_input(commit).unwrap();
        assert_eq!(
            stamp.apply_ime_input(&mut ui, &mut (), &mut text, &packet, &[]),
            Some(TextInputOutcome::Applied)
        );
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "文");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn empty_surrounding_delete_does_not_revive_a_rejected_batch() {
    // Four bytes back from the caret splits the emoji despite being in bounds.
    let (mut ui, mut text, [node, _]) = editors_with_text("😀a");
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    let stamp = enable(&mut cache, &mut ui);
    cache.linux_input(stamp, Ime::Enabled);
    for before in [4, 0] {
        assert!(
            cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, before, 0)
                .is_none()
        );
    }
    assert!(cache.linux_input(stamp, Ime::Commit("文".into())).is_none());
    assert_eq!(cache.linux.committed_surrounding(), Some(("😀a", [5; 2])));
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "😀a");
}
