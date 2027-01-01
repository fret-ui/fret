use super::*;
use fret_core::{WakeDemand, behaviors::LayerKind};

struct Sequence<'a> {
    gallery: &'a mut HeadlessGallery,
    id: SurfaceId,
    ui: &'a mut HostedSurface,
    seed: u32,
}

impl Sequence<'_> {
    fn random(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    fn event(&mut self, event: InputEvent) {
        let (input, _) = headless_frame_input(self.ui.root, SCREEN, self.gallery.text_scale);
        self.ui
            .prepare_input_layout(
                self.id,
                &event,
                input,
                &mut self.gallery.text_cache,
                self.gallery.app.as_mut(),
            )
            .unwrap();
        dispatch_gallery_event(self.gallery, self.id, self.ui, event);
    }

    fn step(&mut self, ms: u64) -> Result<()> {
        advance_headless(
            self.gallery,
            self.id,
            self.ui,
            SCREEN,
            Duration::from_millis(ms),
        )
    }

    fn traps(&self) -> Vec<NodeId> {
        self.ui
            .tree
            .surface_layers(self.ui.root)
            .filter(|l| {
                matches!(
                    l.kind,
                    LayerKind::Menu | LayerKind::Modal | LayerKind::Popover
                )
            })
            .map(|l| l.root)
            .collect()
    }

    fn idle(&mut self, phase: &str) -> Result<()> {
        // Exercise the actual transitions first. Only silence ongoing authored loops
        // for the parking probe, never during hover, activation or interruption.
        self.step(200)?;
        self.step(200)?;
        let looping = self.ui.tree.has_active_animations()
            || (self.ui.tree.caret_redraw_after(self.ui.root).is_none()
                && matches!(
                    self.ui
                        .wake_demand(self.ui.tree.frame_monotonic_ns())
                        .demand(),
                    WakeDemand::OneShotDeadline { .. }
                ));
        if looping {
            self.ui.tree.set_reduced_motion(true);
        }
        let result = self.check_idle(phase);
        if looping {
            self.ui.tree.set_reduced_motion(false);
            self.step(16)?;
        }
        result
    }

    fn check_idle(&mut self, phase: &str) -> Result<()> {
        for ms in [200, 200, 200, 16, 16] {
            self.step(ms)?;
        }
        // A focused editor legitimately schedules caret blinks. Verify its store
        // first, then blur the editor before checking for parking.
        if self.ui.tree.caret_redraw_after(self.ui.root).is_some() {
            let revision = self.ui.store.value_revision();
            let wake = self.ui.store.path("showcase.perf.wake");
            assert_eq!(
                self.ui.store.get(wake).and_then(UiValue::as_str),
                Some("Scheduled"),
                "{phase} focused"
            );
            for _ in 0..40 {
                self.step(16)?;
            }
            assert_eq!(revision, self.ui.store.value_revision(), "{phase} focused");
            self.ui.tree.set_focus(None);
            for ms in [200, 200, 16, 16] {
                self.step(ms)?;
            }
        }
        let revision = self.ui.store.value_revision();
        let wake = self.ui.store.path("showcase.perf.wake");
        assert_eq!(
            self.ui.store.get(wake).and_then(UiValue::as_str),
            Some("Parked"),
            "{:?}/{phase}",
            self.id
        );
        for tick in 0..60 {
            self.step(16)?;
            let demand = self
                .ui
                .wake_demand(self.ui.tree.frame_monotonic_ns())
                .demand();
            let delta = self.ui.store.value_revision() - revision;
            assert_eq!(
                (delta, demand),
                (0, WakeDemand::Parked),
                "{:?}/{phase} seed {} tick {tick}",
                self.id,
                self.seed
            );
        }
        Ok(())
    }

    fn key(&mut self, key: KeyCode) {
        self.event(gallery_key(key.clone()));
        self.event(InputEvent::KeyUp {
            stroke: KeyStroke::logical(key, Default::default()),
        });
    }

    fn dismiss(&mut self, baseline: &[NodeId]) -> Result<()> {
        self.key(KeyCode::Escape);
        self.event(PointerPhase::Move([0.; 2]).at(PointerId::Mouse, [1., 1.]));
        for _ in 0..4 {
            self.step(100)?;
        }
        let traps = self.traps();
        assert!(
            traps.iter().all(|root| baseline.contains(root)),
            "{:?} seed {} leaked a modal or menu: {traps:?}",
            self.id,
            self.seed
        );
        assert!(self.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert!(!palette_open(&self.ui.store));
        assert!(!self.gallery.app.palette_contexts.contains_key(&self.id));
        Ok(())
    }

    fn exercise(&mut self, node: NodeId, palette: bool) -> Result<()> {
        let baseline = self.traps();
        let button = if std::iter::successors(Some(node), |&n| self.ui.tree.parent(n)).any(|n| {
            self.ui.tree.key(n) == Some("context_menu")
                || self.gallery.app.mounts[&self.id].tag(n) == Some("context_menu")
        }) {
            PointerButton::Secondary
        } else {
            PointerButton::Primary
        };
        let seed = self.seed;
        let rect = self
            .ui
            .tree
            .visual_bounds(node)
            .ok_or("trigger has no bounds")?;
        let point = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
        self.event(PointerPhase::Move([0.; 2]).at(PointerId::Mouse, point));
        self.idle("hover")?;
        self.event(PointerPhase::Down(button).at(PointerId::Mouse, point));
        self.event(PointerPhase::Up(button).at(PointerId::Mouse, point));
        self.step(16)?;
        let flags = SemanticsFlags::EXPANDED | SemanticsFlags::SELECTED;
        let opened = self.ui.tree.semantic_flags(node) & flags;
        if palette {
            assert!(
                palette_panel(self.ui).is_some(),
                "missing palette on {:?}",
                self.id
            );
        } else {
            assert!(
                !opened.is_empty() || self.traps().iter().any(|root| !baseline.contains(root)),
                "{:?} {node:?} did not activate via {button:?}: {:?}, path {:?}",
                self.id,
                self.ui
                    .tree
                    .semantic_node(node)
                    .map(|i| (i.role, i.has_popup, i.label)),
                std::iter::successors(Some(node), |&n| self.ui.tree.parent(n))
                    .map(|n| (
                        self.ui.tree.key(n),
                        self.gallery.app.mounts[&self.id].tag(n)
                    ))
                    .collect::<Vec<_>>()
            );
        }
        self.idle("open")?;
        self.dismiss(&baseline)?;

        // Vary press duration and inter-click delay independently. Window
        // activation can also move keyboard focus while a layer is exiting.
        for _ in 0..10 {
            let bits = self.random();
            self.event(PointerPhase::Down(button).at(PointerId::Mouse, point));
            self.step(u64::from((bits >> 8) % 32))?;
            if bits & 1 != 0 {
                self.key(KeyCode::Escape);
            }
            self.event(PointerPhase::Up(button).at(PointerId::Mouse, point));
            self.step(8)?;
            if bits & 2 != 0 {
                self.key(KeyCode::Escape);
            }
            if bits & 4 != 0 {
                self.event(InputEvent::WindowFocus(false));
                self.step(100)?;
                self.event(InputEvent::WindowFocus(true));
                self.key(KeyCode::Tab);
            }
            self.step(u64::from((bits >> 16) % 48))?;
        }
        // Escape targets the frontmost presented layer. First finish any
        // interrupted entrances, then check closure and idle separately.
        for _ in 0..8 {
            self.step(50)?;
        }
        self.dismiss(&baseline)?;
        self.idle("dismissed")?;
        self.event(PointerPhase::Move([0.; 2]).at(PointerId::Mouse, point));
        self.event(PointerPhase::Down(button).at(PointerId::Mouse, point));
        self.event(PointerPhase::Up(button).at(PointerId::Mouse, point));
        self.step(16)?;
        self.step(200)?;
        assert_eq!(
            self.ui.tree.semantic_flags(node) & flags,
            opened,
            "{:?} failed to reopen {node:?}, seed {seed}",
            self.id
        );
        if !palette && opened.is_empty() {
            assert!(
                self.traps().iter().any(|root| !baseline.contains(root)),
                "{:?} failed to reopen popup {node:?}",
                self.id
            );
        }
        if palette {
            assert!(palette_panel(self.ui).is_some());
            // A controlled owner can close the layer without emitting dismiss.
            set_bool(&mut self.ui.store, PALETTE_OPEN_PATH, false);
            self.step(16)?;
            assert!(!self.gallery.app.palette_contexts.contains_key(&self.id));
        }
        self.dismiss(&baseline)
    }
}

// Partition by catalog position so cold builds stay within the normal nextest deadline.
macro_rules! sweep {
    ($($name:ident),+) => {
        const BATCHES: &[&str] = &[$(stringify!($name)),+];
        $(#[test]
        fn $name() -> Result<()> {
            stateful_surface_sequences(BATCHES.iter().position(|&name| name == stringify!($name)).unwrap())
        })+
    };
}
sweep!(
    batch_0, batch_1, batch_2, batch_3, batch_4, batch_5, batch_6, batch_7, batch_8, batch_9,
    batch_10, batch_11
);

fn stateful_surface_sequences(batch: usize) -> Result<()> {
    let catalog = StoryCatalog::discover()?;
    let (mut gallery, mut showcases) = HeadlessGallery::new()?;
    let mut stories = mount_stories(
        &mut gallery.app,
        &mut showcases,
        &catalog,
        catalog
            .iter()
            .enumerate()
            .skip(batch)
            .step_by(BATCHES.len()),
        mount_story,
    )?;
    exercise_surfaces(&mut gallery, &mut stories)
}

fn showcase(surface: SurfaceId) -> Result<()> {
    let (mut gallery, mut showcases) = HeadlessGallery::new()?;
    let ui = showcases.iter_mut().find(|(id, _)| *id == surface).unwrap();
    exercise_surfaces(&mut gallery, std::slice::from_mut(ui))
}

#[test]
fn app_showcase() -> Result<()> {
    showcase(APP_SURFACE)
}
#[test]
fn studio_showcase() -> Result<()> {
    showcase(STUDIO_SURFACE)
}
#[test]
fn dual_showcase() -> Result<()> {
    showcase(DUAL_SURFACE)
}

fn exercise_surfaces(gallery: &mut HeadlessGallery, surfaces: &mut [GallerySurface]) -> Result<()> {
    let mut seed = 0xa547_28e1;
    for (id, ui) in surfaces {
        step_headless(gallery, *id, ui, SCREEN)?;
        let mut run = Sequence {
            gallery,
            id: *id,
            ui,
            seed,
        };
        // Infinite authored effects (spinners, skeletons) have no settled frame.
        // Check their live store and reduced-motion settlement before normal input.
        for _ in 0..4 {
            run.step(200)?;
        }
        if run.ui.tree.has_active_animations()
            || matches!(
                run.ui
                    .wake_demand(run.ui.tree.frame_monotonic_ns())
                    .demand(),
                WakeDemand::OneShotDeadline { .. }
            )
        {
            let rev = run.ui.store.value_revision();
            for _ in 0..10 {
                run.step(16)?;
            }
            assert_eq!(rev, run.ui.store.value_revision(), "active paint on {id:?}");
            run.ui.tree.set_reduced_motion(true);
            run.step(200)?;
            run.ui.tree.set_reduced_motion(false);
            run.step(16)?;
        }
        let stage = run.ui.tree.find_by_key(run.ui.root, "story_stage");
        let mut palette = None;
        let mut targets = Vec::new();
        let mut tabs = Vec::new();
        for node in run.ui.tree.node_ids() {
            let Some(info) = run.ui.tree.semantic_node(node) else {
                continue;
            };
            if info.flags.intersects(
                SemanticsFlags::DISABLED | SemanticsFlags::HIDDEN | SemanticsFlags::EXPANDED,
            ) {
                continue;
            }
            if info.role == SemanticsRole::Tab && info.flags.contains(SemanticsFlags::SELECTED) {
                continue;
            }
            let launcher = info.test_id.as_deref() == Some("nav-palette");
            if !(launcher
                || matches!(info.role, SemanticsRole::ComboBox | SemanticsRole::Tab)
                || info.has_popup.is_some())
            {
                continue;
            }
            if !launcher
                && let Some(stage) = stage
                && !std::iter::successors(Some(node), |&n| run.ui.tree.parent(n))
                    .any(|n| n == stage)
            {
                continue;
            }
            // A date combobox click edits its draft. Its sibling trigger opens the dialog.
            let mount = &run.gallery.app.mounts[id];
            let node = if info.role == SemanticsRole::ComboBox
                && run.ui.tree.text_edit(node).is_some()
                && let Some(parent) = run.ui.tree.parent(node)
            {
                run.ui
                    .tree
                    .children(parent)
                    .iter()
                    .copied()
                    .find(|&n| mount.part(n) == Some("trigger"))
                    .unwrap_or(node)
            } else {
                node
            };
            let Some(rect) = run.ui.tree.visual_bounds(node) else {
                continue;
            };
            let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
            if run
                .ui
                .tree
                .hit_test(run.ui.root, center)
                .is_some_and(|hit| {
                    std::iter::successors(Some(hit), |&n| run.ui.tree.parent(n)).any(|n| n == node)
                })
            {
                if launcher {
                    palette = Some(node);
                } else if info.role == SemanticsRole::Tab {
                    tabs.push(node);
                } else {
                    targets.push(node);
                }
            }
        }
        // Popups and tabs exercise different capture, focus, and dismissal paths.
        // Probe the popup first so switching tabs cannot unmount it.
        let local = !targets.is_empty() || !tabs.is_empty();
        for candidates in [targets, tabs] {
            if !candidates.is_empty() {
                let node = candidates[run.random() as usize % candidates.len()];
                run.exercise(node, false)?;
            }
        }
        if *id == APP_SURFACE || !local {
            if let Some(trigger) = palette {
                run.exercise(trigger, true)?;
            } else {
                run.idle("mounted")?;
            }
        }
        assert!(!palette_open(&run.ui.store));
        assert!(!run.gallery.app.palette_contexts.contains_key(id));
        seed = run.random();
    }
    assert!(gallery.app.errors.is_empty(), "{:?}", gallery.app.errors);
    Ok(())
}

#[test]
fn rapid_shortcut_toggles_follow_the_live_modal() -> Result<()> {
    let (mut gallery, [(id, mut ui), _, _]) = HeadlessGallery::new()?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    toggle_palette(&mut gallery, id, &mut ui)
}

fn toggle_palette(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
) -> Result<()> {
    let mut modifiers = ui.tree.shortcut_platform().primary_modifiers();
    modifiers.shift = true;
    let stroke = KeyStroke::logical(KeyCode::Character("p".into()), modifiers);
    let mut run = Sequence {
        gallery,
        id,
        ui,
        seed: 0xa547_28e1,
    };
    let baseline = run.traps();
    for press in 0..10 {
        run.event(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        run.event(InputEvent::KeyUp {
            stroke: stroke.clone(),
        });
        run.step(4)?;
        let expected = press % 2 == 0;
        assert_eq!(palette_open(&run.ui.store), expected, "press {press}");
        assert_eq!(
            palette_panel(run.ui).is_some(),
            expected,
            "panel on press {press}"
        );
        assert_eq!(
            run.gallery.app.palette_contexts.contains_key(&id),
            expected,
            "session on press {press}"
        );
    }
    run.idle("shortcut burst")?;
    assert_eq!(run.traps(), baseline);
    Ok(())
}

#[test]
fn shortcuts_keep_story_and_gallery_palettes_independent() -> Result<()> {
    for story in ["app.overlays", "app.app-shell"] {
        let (mut gallery, id, mut ui) = headless_story(story)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let stage = ui.tree.find_by_key(ui.root, "story_stage").unwrap();
        let panel = ui.tree.find_by_key(stage, "command_palette_panel").unwrap();
        assert_ne!(Some(panel), gallery_palette_panel(&ui));
        toggle_palette(&mut gallery, id, &mut ui)?;
        if story == "app.app-shell" {
            let trigger = ui
                .tree
                .find_by_key(stage, "command_palette_trigger")
                .unwrap();
            click_node(&mut gallery, id, &mut ui, trigger, SCREEN)?;
            settle_headless(&mut gallery, id, &mut ui, SCREEN)?;
        }
        let search = ui
            .tree
            .find_by_key(panel, "command_palette_search")
            .unwrap();
        ui.tree.set_focus(Some(search));
        assert_eq!(ui.tree.focused(), Some(search), "{story}");
        assert!(palette_panel(&ui).is_none());
        toggle_palette(&mut gallery, id, &mut ui)?;
        assert!(ui.tree.is_available(search), "{story}");
    }
    Ok(())
}

#[test]
fn range_slider_drag_updates_continuously_and_parks() -> Result<()> {
    let (mut gallery, id, mut ui) = headless_story("app.controls")?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let stage = ui.tree.find_by_key(ui.root, "story_stage").unwrap();
    let track = ui.tree.find_by_key(stage, "slider_track").unwrap();
    let thumb = ui.tree.find_by_key(stage, "slider_thumb").unwrap();
    let bounds = ui.tree.visual_bounds(track).unwrap();
    let mut run = Sequence {
        gallery: &mut gallery,
        id,
        ui: &mut ui,
        seed: 0xa547_28e1,
    };
    let mut point = [
        bounds.x + bounds.width * 0.25,
        bounds.y + bounds.height / 2.,
    ];
    run.event(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    let mut x = run.ui.tree.visual_bounds(thumb).unwrap().x;
    for _ in 0..20 {
        let dx = bounds.width * 0.02;
        point[0] += dx;
        run.event(PointerPhase::Move([dx, 0.]).at(PointerId::Mouse, point));
        run.step(16)?;
        assert!(run.ui.tree.pointer_capture(PointerId::Mouse).is_some());
        let next = run.ui.tree.visual_bounds(thumb).unwrap().x;
        assert!(next > x, "thumb stalled at {x} -> {next}");
        x = next;
    }
    run.event(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    assert!(run.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    run.idle("slider released")
}
