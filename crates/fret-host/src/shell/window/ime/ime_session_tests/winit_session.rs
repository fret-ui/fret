use super::super::super::window_seam::ImeEnableOutcome;
use super::*;
use dispatch::{WinitGeometry, winit_cursor_query};
use fret_dockspace::PanePlacement;
use fret_render::Rect;

fn pane() -> PanePlacement {
    PanePlacement::new(
        dockspace::SurfaceId::const_new::<1>(),
        dockspace::ItemId::const_new::<1>(),
        Rect::new(40., 20., 60., 60.),
        Rect::new(48., 28., 44., 40.),
    )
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
    let query = ImeQuery::new(
        NodeId::default(),
        ImePurpose::Normal,
        Rect::new(4., 4., 40., 30.),
        false,
        None,
    );
    for (dpi, scale) in [(1., 1.), (1.25, 1.25), (1.5, 1.5), (2., 2.), (1.25, 2.)] {
        let map = mapping(dpi, scale);
        let clipped = winit_cursor_query(query.clone(), map, Some(pane()));
        assert!(!clipped.clipped());
        let physical = [
            8. + 48. * scale,
            12. + 28. * scale,
            32. * scale,
            26. * scale,
        ];
        let expected = physical.map(|px| f64::from(px) / f64::from(dpi));
        let mut updates = Vec::new();
        for _ in 0..2 {
            cache.sync_for_window(
                Some(query.clone()),
                WinitGeometry {
                    mapping: map,
                    pane: Some(pane()),
                },
                |area| {
                    updates.push(ImeUpdate::Enable(area));
                    ImeEnableOutcome::EnabledPendingAck
                },
                |update| {
                    updates.push(update);
                    true
                },
            );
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
                let query = ImeQuery::new(
                    NodeId::default(),
                    ImePurpose::Normal,
                    cursor_area,
                    false,
                    None,
                );
                let clipped = winit_cursor_query(query, map, placement);
                let visible = (!clipped.clipped()).then_some(clipped.cursor_area());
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
                        assert_eq!(
                            rect.intersection(map.physical_rect(pane.clip())),
                            Some(rect)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn fractional_ime_updates_fit_inside_both_pane_and_content_edges() {
    for dpi in [1.25, 1.5] {
        let map = mapping(dpi, 2.);
        for (clip, right, bottom, extent) in [
            (Rect::new(48., 28., 24., 22.), 72., 50., 1.),
            (pane().clip(), 80., 60., 1.),
            (Rect::new(71.75, 49.75, 0.25, 0.25), 72., 50., 0.5),
        ] {
            let mut cache = ImeCache::default();
            let mut updates = Vec::new();
            let geometry = || WinitGeometry {
                mapping: map,
                pane: Some(PanePlacement::new(
                    pane().surface(),
                    pane().item(),
                    pane().layout_bounds(),
                    clip,
                )),
            };
            // Each corner leaves just a quarter of a physical pixel visible.
            for (dx, dy) in [(0.125, 0.125), (2., 0.125), (0.125, 2.)] {
                let query = ImeQuery::new(
                    NodeId::default(),
                    ImePurpose::Normal,
                    Rect::new(right - 40. - dx, bottom - 20. - dy, 4., 4.),
                    false,
                    None,
                );
                cache.sync_for_window(
                    Some(query),
                    geometry(),
                    |area| {
                        updates.push(ImeUpdate::Enable(area));
                        ImeEnableOutcome::EnabledPendingAck
                    },
                    |update| {
                        updates.push(update);
                        true
                    },
                );
            }
            let x = 8. + right * 2.;
            let y = 12. + bottom * 2.;
            let area = |w, h| [x - w, y - h, w, h].map(|v| f64::from(v) / f64::from(dpi));
            let mut expected = vec![ImeUpdate::Enable(area(extent, extent))];
            if extent == 1. {
                expected.extend([
                    ImeUpdate::CursorArea(area(4., 1.)),
                    ImeUpdate::CursorArea(area(1., 4.)),
                ]);
            }
            assert_eq!(updates, expected);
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
        let query = ImeQuery::new(
            node,
            ImePurpose::Normal,
            Rect::new(10., y, 2., 12.),
            clipped,
            Some(mark),
        );
        cache.settle_target(
            Some((SURFACE, &ui)),
            Some(query),
            WinitGeometry {
                mapping: map,
                pane: Some(pane()),
            },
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

#[cfg(any(
    all(feature = "backend-cpu", target_os = "linux"),
    all(target_os = "macos", panic = "abort", feature = "native-ime-replay")
))]
impl crate::session::driver::Driver<()> {
    pub(in crate::session) fn native_empty_delete_batches(
        events: &dyn winit::event_loop::ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use crate::{HostWindowId, session::driver::Driver};
        use winit::event::WindowEvent;

        struct Commits(usize);
        impl HostApp for Commits {
            fn intercept_input(
                &mut self,
                _: SurfaceId,
                _: &mut HostedSurface,
                event: &InputEvent,
            ) -> bool {
                self.0 += usize::from(matches!(event, InputEvent::TextCommit(_)));
                false
            }
        }

        let id = HostWindowId::PRIMARY;
        for (published, preedit, rejected) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
            #[cfg(target_os = "linux")]
            (false, false, true),
        ] {
            let (ui, _, [node, _]) = editors_with_text("😀a");
            let session = Driver::<Commits>::native_test_session(ui);
            let mut driver = Driver::open_native_test_window(session, Commits(0), events, proxy);
            driver.native_test_event(events, id, WindowEvent::RedrawRequested);
            driver.native_test_event(events, id, WindowEvent::Focused(true));
            let (window, surface, ui, text) = driver.session.active_mut(id).unwrap();
            // Feed the winit transport on macOS too. No AppKit packet may race it.
            #[cfg(target_os = "macos")]
            {
                window.macos_ime = None;
            }
            window.ime = ImeCache::default();
            ui.tree.set_focus(Some(node));
            assert!(ui.tree.set_text_selection_utf16(node, [3; 2]));
            ui.layout(window.input_mapping().render_surface(), text)
                .unwrap();
            let stamp = window.publish_test_ime(surface, ui, text).unwrap();
            if !published {
                window.ime.surrounding = None;
            }
            assert_eq!(window.surrounding_stamp(), published.then_some(stamp));
            let send = |driver: &mut Driver<Commits>, ime| {
                driver.native_test_event(events, id, WindowEvent::Ime(ime))
            };
            let delete = |before_bytes| Ime::DeleteSurrounding {
                before_bytes,
                after_bytes: 0,
            };
            if preedit {
                send(&mut driver, Ime::Preedit("ni".into(), None));
            }
            if rejected {
                // Four bytes back splits the emoji. The dependent commit must stay fenced.
                send(&mut driver, delete(4));
            }
            let mark = |driver: &Driver<Commits>| {
                driver
                    .session
                    .surface(SURFACE)
                    .unwrap()
                    .tree
                    .marked_range_utf16(node)
            };
            let expected_mark = preedit.then_some(Utf16Range::new(3, 5));
            assert_eq!(mark(&driver), expected_mark);
            send(&mut driver, delete(0));
            assert_eq!(mark(&driver), expected_mark);
            send(&mut driver, Ime::Commit("文".into()));
            let ui = driver.session.surface(SURFACE).unwrap();
            assert_eq!(
                ui.tree.text_edit(node).unwrap().draft(),
                if rejected { "😀a" } else { "😀a文" }
            );
            assert_eq!(mark(&driver), None);
            assert_eq!(driver.app.0, usize::from(!rejected));
        }
    }
}

#[test]
fn already_active_enable_admits_direct_commits_without_enable_ack() {
    let (ui, mut text, [node, _]) = editors_with_text("");
    let mut cache = ImeCache::default();
    let target = ImeTarget::current(SURFACE, &ui);
    let query = ui.tree.ime_query(ui.root, &mut text);
    let map = mapping(1., 1.);

    // Winit AlreadyEnabled -> ImeEnableOutcome::AlreadyActive skips awaiting Ime::Enabled.
    cache.sync_target(
        target,
        query.clone(),
        map,
        |_| ImeEnableOutcome::AlreadyActive,
        |_| true,
    );
    cache.occupant = ui.tree.occupant_id(node);
    assert!(cache.handoff.is_active());
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("你".into()))
            .is_some()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("好".into()))
            .is_some()
    );

    // After native Ime::Disabled, re-enable returning AlreadyActive also restores active admission.
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Disabled).is_some());
    assert!(cache.handoff.reenable_pending());
    cache.sync_target(
        target,
        query,
        map,
        |_| ImeEnableOutcome::AlreadyActive,
        |_| true,
    );
    assert!(cache.handoff.is_active());
    assert!(!cache.handoff.reenable_pending());
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("!".into()))
            .is_some()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("?".into()))
            .is_some()
    );
}

#[cfg(all(target_os = "macos", panic = "abort", feature = "native-ime-replay"))]
#[test]
#[ignore = "requires WindowServer and the main-thread test harness"]
fn winit_empty_delete_driver_batches() {
    // The synthetic input batch needs a native window, but no running NSApplication.
    let events = winit::platform::macos::EventLoop::new(&Default::default()).unwrap();
    let target = events.window_target();
    let (proxy, _receiver) = crate::session::HostEventProxy::channel(target.create_proxy());
    crate::session::driver::Driver::<()>::native_empty_delete_batches(target, &proxy);
}
