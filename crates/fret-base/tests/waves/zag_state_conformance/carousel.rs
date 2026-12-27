use fret_base::WriteOutcome;
use fret_core::{
    EditPhase, FrameClockSample, InputEvent, KeyCode, KeyStroke, PointerButton, PointerId,
    PseudoState, SeatId, WakeDemand,
    input::PointerPhase,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole},
};

use super::Scene;

const SOURCE: &str = r#"@fret(1)
extern current: Int
action page_request(Int)
component AutoplayCarousel(page: Int) wraps headless::Carousel {
    event change(Int)
    col(key: "carousel", w: 150px, wrap: true, autoplay: 100, page: page) {
        button(key: "autoplay", w: 80px, h: 24px) @wire(headless::Carousel::AutoplayToggle) as part autoplay_toggle
        row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide
        row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide
    }
}
export component Main() {
    col {
        AutoplayCarousel(page: current) {
            on change(value) => emit page_request(value)
        }
        button(key: "outside", value: "Outside", w: 300px, h: 30px)
    }
}
"#;

fn at(scene: &mut Scene, ms: u64) {
    scene.base.advance_with_timer_clock(
        &mut scene.tree,
        &mut scene.store,
        FrameClockSample {
            frame_epoch: ms + 1,
            dt_seconds: 0.0,
            monotonic_ns: ms * 1_000_000,
        },
    );
    scene.layout();
}

fn wake(scene: &Scene, ms: u64) -> WakeDemand {
    scene
        .base
        .surface_timer_wake_demand(&scene.tree, scene.mount.root(), ms * 1_000_000)
        .demand
}

fn hover(scene: &mut Scene, key: &str) {
    scene.send(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: scene.center(key),
        delta: [0.0, 0.0],
    });
}

fn toggle_semantics(scene: &Scene, paused: bool) {
    let toggle = scene.node("autoplay");
    let semantics = scene.tree.semantic_node(toggle).unwrap();
    assert_eq!(semantics.role, SemanticsRole::Button);
    assert_eq!(semantics.label.as_deref(), Some("Pause autoplay"));
    assert_eq!(semantics.pressed, Some(paused));
    assert!(semantics.actions.contains(SemanticsActions::ACTIVATE));
    assert_eq!(
        scene
            .tree
            .pseudo_state(toggle)
            .contains(PseudoState::CHECKED),
        paused
    );
    assert_eq!(
        scene.tree.state_attr(toggle, "data-autoplay"),
        Some(if paused { "paused" } else { "playing" }),
    );
}

#[test]
fn carousel_user_pause_survives_hover_focus_and_window_blur_until_resumed() {
    let mut scene = Scene::new(SOURCE, &[("current", 1_i64.into())]);
    let surface = scene.mount.root();
    let toggle = scene.node("autoplay");
    let outside = scene.node("outside");
    at(&mut scene, 0);
    assert_eq!(
        wake(&scene, 0),
        WakeDemand::OneShotDeadline {
            deadline_ns: 100_000_000
        }
    );
    toggle_semantics(&scene, false);

    assert!(scene.tree.set_focus_in(surface, toggle));
    assert!(
        scene
            .send(InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                repeat: false,
            })
            .consumed
    );
    toggle_semantics(&scene, true);
    assert_eq!(wake(&scene, 0), WakeDemand::Parked);

    hover(&mut scene, "autoplay");
    scene.send(InputEvent::WindowFocus(false));
    at(&mut scene, 450);
    assert_eq!(wake(&scene, 450), WakeDemand::Parked);
    scene.send(InputEvent::WindowFocus(true));
    assert!(scene.tree.set_focus_in(surface, outside));
    hover(&mut scene, "outside");
    at(&mut scene, 900);
    toggle_semantics(&scene, true);
    assert_eq!(wake(&scene, 900), WakeDemand::Parked);
    assert!(scene.tree.pending_actions().is_empty());
    assert_eq!(scene.state("carousel").accepted_value().as_i64(), Some(1));

    let request = SemanticActionRequest::new(&scene.tree, toggle, SemanticsActions::ACTIVATE, None);
    let dispatched = scene.base.dispatch_semantic_detailed(
        &mut scene.tree,
        &mut scene.store,
        surface,
        SeatId::PRIMARY,
        request,
    );
    assert!(dispatched.handled && dispatched.consumed_activate);
    assert!(dispatched.edit_key.is_none());
    toggle_semantics(&scene, false);
    assert_eq!(
        wake(&scene, 900),
        WakeDemand::OneShotDeadline {
            deadline_ns: 1_000_000_000
        }
    );
    at(&mut scene, 999);
    assert!(scene.state("carousel").edit_key().is_none());
    assert!(scene.tree.pending_actions().is_empty());
    at(&mut scene, 1000);
    let edit = scene.state("carousel").edit_key().unwrap();
    let batch = scene
        .store
        .publish_frame(&mut scene.tree, [&mut scene.mount])
        .unwrap();
    let [request] = batch.actions.as_slice() else {
        panic!("expected one autoplay request: {batch:?}")
    };
    assert_eq!(request.edit_phase(), Some(EditPhase::Commit));
    assert_eq!(scene.base.edit_key_for_action(&request.action), Some(edit));
    assert_eq!(scene.state("carousel").accepted_value().as_i64(), Some(1));
    assert_eq!(wake(&scene, 1000), WakeDemand::Parked);

    // Pause by mouse while a page change is in flight. The page may settle while paused.
    let point = scene.center("autoplay");
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        assert!(scene.send(phase.at(PointerId::Mouse, point)).consumed);
    }
    toggle_semantics(&scene, true);
    assert!(scene.base.acknowledge_write(
        &mut scene.tree,
        &mut scene.store,
        edit,
        WriteOutcome::Accepted {
            canonical: 2_i64.into(),
            revision: 2
        },
    ));
    assert!(scene.tree.set_focus_in(surface, outside));
    hover(&mut scene, "outside");
    at(&mut scene, 1500);
    assert_eq!(scene.state("carousel").accepted_value().as_i64(), Some(2));
    assert_eq!(wake(&scene, 1500), WakeDemand::Parked);
    assert!(scene.state("carousel").edit_key().is_none());
}

#[test]
fn carousel_pause_api_releases_the_deadline_and_resumes_from_the_sampled_time() {
    let mut scene = Scene::new(SOURCE, &[("current", 1_i64.into())]);
    let carousel = scene.base.control(scene.node("carousel")).unwrap();
    at(&mut scene, 0);
    scene.base.sample_timer_time(&scene.tree, 40_000_000);
    assert!(
        scene
            .base
            .set_carousel_autoplay_paused(&mut scene.tree, carousel, true)
    );
    assert_eq!(scene.base.carousel_autoplay_paused(carousel), Some(true));
    assert_eq!(wake(&scene, 40), WakeDemand::Parked);
    assert!(
        !scene
            .base
            .set_carousel_autoplay_paused(&mut scene.tree, carousel, true)
    );
    scene.base.sample_timer_time(&scene.tree, 60_000_000);
    assert!(
        scene
            .base
            .set_carousel_autoplay_paused(&mut scene.tree, carousel, false)
    );
    assert_eq!(scene.base.carousel_autoplay_paused(carousel), Some(false));
    assert_eq!(
        wake(&scene, 60),
        WakeDemand::OneShotDeadline {
            deadline_ns: 160_000_000
        }
    );
}

#[test]
fn carousel_clickable_card_taps_and_horizontal_drags_are_exclusive() {
    let source = SOURCE
        .replace("@fret(1)", "@fret(1)\naction activated()")
        .replace(
            "row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide",
            r#"row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide {
                button(key: "card", w: 150px, h: 60px) {
                    on click => emit activated()
                }
            }"#,
        );
    let mut scene = Scene::new(&source, &[("current", 1.into())]);
    scene.click("card");
    assert!(
        matches!(scene.actions().as_slice(), [fret_core::UiAction::Trigger { action, .. }] if scene.store.action_interner().resolve(*action) == Some("activated"))
    );
    let point = scene.center("card");
    let end = [point[0] - 60.0, point[1]];
    scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    scene.send(PointerPhase::Move([-60.0, 0.0]).at(PointerId::Mouse, end));
    scene.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
    assert!(
        matches!(scene.actions().as_slice(), [fret_core::UiAction::Trigger { action, payload: Some(value), .. }] if scene.store.action_interner().resolve(*action) == Some("page_request") && value.as_i64() == Some(2))
    );
}

#[test]
fn overlapping_snaps_cover_the_tail_and_page_keys_follow_the_stride() {
    let source = r#"@fret(1)
export component Main() {
    carousel(key: "carousel", slides_per_page: 3 STEP) {
        row(key: "a") @wire(headless::Carousel::Slide) as part slide
        row(key: "b") @wire(headless::Carousel::Slide) as part slide
        row(key: "c") @wire(headless::Carousel::Slide) as part slide
        row(key: "d") @wire(headless::Carousel::Slide) as part slide
        row(key: "e") @wire(headless::Carousel::Slide) as part slide
        row(key: "f") @wire(headless::Carousel::Slide) as part slide
        button(key: "first", item_key: "a") @wire(headless::Carousel::Dot) as part dot
        button(key: "second", item_key: "target") @wire(headless::Carousel::Dot) as part dot
        button(key: "third") @wire(headless::Carousel::Dot) as part dot
        button(key: "fourth") @wire(headless::Carousel::Dot) as part dot
    }
}"#;
    let active = |scene: &Scene| {
        ["a", "b", "c", "d", "e", "f"]
            .into_iter()
            .filter(|key| scene.tree.state_attr(scene.node(key), "data-active") == Some("true"))
            .collect::<Vec<_>>()
    };
    for (step, target, second, last, tail) in [
        (
            ", slides_per_move: 1",
            "b",
            ["b", "c", "d"],
            4,
            vec!["d", "e", "f"],
        ),
        (
            ", slides_per_move: 2",
            "c",
            ["c", "d", "e"],
            3,
            vec!["d", "e", "f"],
        ),
        ("", "b", ["d", "e", "f"], 2, vec!["d", "e", "f"]),
        ("", "d", ["d", "e", "f"], 2, vec!["d", "e", "f"]),
    ] {
        let mut scene = Scene::new(&source.replace("STEP", step).replace("target", target), &[]);
        scene.focus("first");
        assert_eq!(active(&scene), ["a", "b", "c"]);
        assert!(scene.key(KeyCode::PageDown).consumed);
        assert_eq!(active(&scene), second);
        assert!(scene.key(KeyCode::PageUp).consumed);
        assert_eq!(active(&scene), ["a", "b", "c"]);
        scene.key(KeyCode::End);
        assert_eq!(
            scene.state("carousel").accepted_value().as_i64(),
            Some(last)
        );
        assert_eq!(active(&scene), tail);
    }
}

#[test]
fn hover_resumes_remaining_time_and_overrides_authored_polite_during_rotation() {
    use fret_core::semantics::LiveRegion;
    let source = SOURCE.replace(
        "button(key: \"autoplay\"",
        r#"text("Page", key: "status", aria_live: .polite) @wire(headless::Carousel::Status) as part status
        button(key: "autoplay""#,
    );
    let mut scene = Scene::new(&source, &[("current", 1.into())]);
    let live = |scene: &Scene| scene.tree.semantic_node(scene.node("status")).unwrap().live;
    at(&mut scene, 0);
    assert_eq!(live(&scene), Some(LiveRegion::Off));
    scene.sample_time(65);
    hover(&mut scene, "autoplay");
    assert_eq!(live(&scene), Some(LiveRegion::Polite));
    at(&mut scene, 400);
    assert_eq!(wake(&scene, 400), WakeDemand::Parked);
    hover(&mut scene, "outside");
    assert_eq!(live(&scene), Some(LiveRegion::Off));
    assert_eq!(
        wake(&scene, 400),
        WakeDemand::OneShotDeadline {
            deadline_ns: 435_000_000
        }
    );
    at(&mut scene, 434);
    assert!(scene.state("carousel").edit_key().is_none());
    at(&mut scene, 435);
    assert!(scene.state("carousel").edit_key().is_some());
}

#[test]
fn window_blur_and_focus_within_share_one_countdown() {
    let mut scene = Scene::new(SOURCE, &[("current", 1.into())]);
    at(&mut scene, 0);
    scene.sample_time(40);
    scene.send(InputEvent::WindowFocus(false));
    at(&mut scene, 200);
    assert_eq!(wake(&scene, 200), WakeDemand::Parked);
    scene.send(InputEvent::WindowFocus(true));
    assert_eq!(
        wake(&scene, 200),
        WakeDemand::OneShotDeadline {
            deadline_ns: 260_000_000
        }
    );
    scene.focus("autoplay");
    at(&mut scene, 220);
    assert_eq!(wake(&scene, 220), WakeDemand::Parked);
    at(&mut scene, 400);
    scene.focus("outside");
    at(&mut scene, 410);
    assert_eq!(
        wake(&scene, 410),
        WakeDemand::OneShotDeadline {
            deadline_ns: 450_000_000
        }
    );
}

#[test]
fn claimed_swipes_use_distance_or_recent_directional_velocity() {
    for (threshold, distance, elapsed, hold, expected) in [
        ("", 20.0, 100, 0, 2),
        (", swipe_threshold: 30", 20.0, 100, 0, 1),
        ("", 14.0, 40, 0, 2),
        ("", 14.0, 41, 0, 1),
        ("", 14.0, 20, 200, 1),
        ("", 11.0, 10, 0, 1),
    ] {
        let mut scene = Scene::new(
            &format!(
                r#"@fret(1)
export component Main() {{
    carousel(key: "carousel", w: 100px{threshold}) {{
        row(key: "first", w: 100px, h: 40px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
        row(w: 100px, h: 40px) @wire(headless::Carousel::Slide) as part slide
    }}
}}"#
            ),
            &[],
        );
        let dragging = |scene: &Scene| {
            scene
                .tree
                .state_attr(scene.node("carousel"), "data-dragging")
                == Some("true")
        };
        at(&mut scene, 0);
        let start = scene.center("first");
        let end = [start[0] - distance, start[1]];
        scene.send(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        assert!(!dragging(&scene));
        scene.sample_time(elapsed);
        scene.send(PointerPhase::Move([-distance, 0.0]).at(PointerId::Mouse, end));
        assert!(dragging(&scene));
        scene.sample_time(elapsed + hold);
        scene.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
        assert_eq!(
            scene
                .tree
                .state_attr(scene.node("carousel"), "data-dragging"),
            Some("false")
        );
        assert_eq!(
            scene.state("carousel").accepted_value().as_i64(),
            Some(expected),
            "{distance} in {elapsed}ms, held {hold}ms"
        );
    }
}

#[test]
fn dotless_stride_and_boundary_keys_share_the_ancestor_scroll_view() {
    for per_page in [2, 3] {
        let source = r#"@fret(1)
export component Main() {
    scroll_view(key: "outer", w: 220px, h: 120px, axis: .y) {
        row(w: 100px, h: 200px)
        carousel(key: "carousel", slides_per_page: COUNT, slides_per_move: 1, autoplay: 5000) {
            row(key: "a") @wire(headless::Carousel::Slide) as part slide
            row(key: "b") @wire(headless::Carousel::Slide) as part slide
            row(key: "c") @wire(headless::Carousel::Slide) as part slide
            button(key: "toggle", w: 100px, h: 24px) @wire(headless::Carousel::AutoplayToggle) as part autoplay_toggle
        }
        row(w: 100px, h: 300px)
    }
}"#
        .replace("COUNT", &per_page.to_string());
        let mut scene = Scene::new(&source, &[]);
        scene.focus("toggle");
        let outer = scene.node("outer");
        assert!(scene.tree.set_scroll_offset(outer, [0.0, 180.0]));
        assert_eq!(scene.tree.scroll_offset(outer)[1], 180.0);
        assert!(scene.key(KeyCode::PageUp).consumed);
        assert!(scene.tree.scroll_offset(outer)[1] < 180.0);
        assert!(scene.tree.set_scroll_offset(outer, [0.0, 180.0]));
        assert_eq!(scene.tree.scroll_offset(outer)[1], 180.0);
        if per_page == 2 {
            assert!(scene.key(KeyCode::PageDown).consumed);
            assert!(!scene.tree.eligibility(scene.node("a")).is_painted());
            assert_eq!(
                scene.tree.state_attr(scene.node("b"), "data-active"),
                Some("true")
            );
            assert_eq!(
                scene.tree.state_attr(scene.node("c"), "data-active"),
                Some("true")
            );
            assert_eq!(scene.tree.scroll_offset(outer)[1], 180.0);
        }
        assert!(scene.key(KeyCode::PageDown).consumed);
        assert!(scene.tree.scroll_offset(outer)[1] > 180.0);
    }
}

#[test]
fn drag_uses_the_slide_viewport_and_preserves_unspent_autoplay_time() {
    let source = SOURCE.replace(
        "row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide\n        row(w: 150px, h: 60px) @wire(headless::Carousel::Slide) as part slide",
        r#"row(w: 100px, h: 60px) @wire(headless::Carousel::Viewport) as part viewport {
            row(key: "card", w: 100px, h: 60px, hit: .opaque) @wire(headless::Carousel::Slide) as part slide
            row(w: 100px, h: 60px) @wire(headless::Carousel::Slide) as part slide
        }"#,
    );
    for distance in [16.0, 21.0] {
        let mut scene = Scene::new(&source, &[("current", 1.into())]);
        at(&mut scene, 0);
        scene.sample_time(65);
        hover(&mut scene, "card");
        let start = scene.center("card");
        let end = [start[0] - distance, start[1]];
        scene.pointer("card", PointerPhase::Down(PointerButton::Primary));
        scene.sample_time(165);
        scene.send(PointerPhase::Move([-distance, 0.0]).at(PointerId::Mouse, end));
        assert_eq!(
            scene
                .tree
                .state_attr(scene.node("carousel"), "data-dragging"),
            Some("true")
        );
        scene.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
        assert_eq!(
            scene.state("carousel").edit_key().is_some(),
            distance >= 20.0
        );
        if distance < 20.0 {
            scene.focus("outside");
            hover(&mut scene, "outside");
            assert_eq!(
                wake(&scene, 165),
                WakeDemand::OneShotDeadline {
                    deadline_ns: 200_000_000
                }
            );
        }
    }
}

#[test]
fn pending_rotation_after_manual_navigation_stays_silent() {
    use fret_core::semantics::LiveRegion;
    let source = SOURCE.replace(
        "button(key: \"autoplay\"",
        r#"text("Page", key: "status", aria_live: .polite) @wire(headless::Carousel::Status) as part status
        button(key: "autoplay""#,
    );
    let mut scene = Scene::new(&source, &[("current", 1.into())]);
    at(&mut scene, 0);
    scene.focus("autoplay");
    assert!(scene.key(KeyCode::PageDown).consumed);
    let edit = scene.state("carousel").edit_key().unwrap();
    assert!(scene.base.acknowledge_write(
        &mut scene.tree,
        &mut scene.store,
        edit,
        WriteOutcome::Accepted {
            canonical: 2_i64.into(),
            revision: 2
        }
    ));
    let live = |scene: &Scene| scene.tree.semantic_node(scene.node("status")).unwrap().live;
    assert_eq!(live(&scene), Some(LiveRegion::Polite));
    scene.focus("outside");
    at(&mut scene, 1);
    at(&mut scene, 101);
    assert!(scene.state("carousel").edit_key().is_some());
    assert_eq!(live(&scene), Some(LiveRegion::Off));
    hover(&mut scene, "autoplay");
    assert_eq!(live(&scene), Some(LiveRegion::Off));
}
