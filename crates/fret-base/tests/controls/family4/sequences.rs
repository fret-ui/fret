use super::helpers::{SOURCE, Ui};
use fret_core::{
    InputEvent, KeyCode, Modifiers, NavDirection, PointerButton, PointerId, PseudoState, SeatId,
    semantics::SemanticActionRequest, semantics::SemanticsActions, semantics::SemanticsFlags,
};
use fret_data::UiValue;

#[derive(Clone, Copy, Debug)]
enum UiOp {
    Aim(SeatId, bool),
    Confirm(SeatId),
    Explicit,
    Cancel(SeatId),
    ReloadRadialCapture,
    RadioWrites,
    RemoveWinner,
}

fn replay(ops: &[UiOp]) -> Result<(), &'static str> {
    let mut ui = Ui::new(SOURCE);
    let root = ui.root();
    let mut expected = [None, None];
    for &op in ops {
        let dial = ui.base.control(ui.node("dial")).unwrap();
        match op {
            UiOp::Aim(seat, west) => {
                let target = ui.base.aim_radial_menu(
                    &mut ui.tree,
                    root,
                    seat,
                    dial,
                    [if west { -1.0 } else { 1.0 }, 0.0],
                    0.25,
                );
                let key = if west { "west" } else { "east" };
                if target != Some(ui.node(key)) {
                    return Err("wrong aim target");
                }
                expected[seat.0 as usize] = Some(key);
            }
            UiOp::Confirm(seat) => {
                let key = expected[seat.0 as usize].take();
                if ui.activate("dial", seat).is_some() != key.is_some()
                    || key.is_some_and(|key| ui.value("dial").as_str() != Some(key))
                {
                    return Err("radial confirmation crossed seats");
                }
            }
            UiOp::Explicit => {
                let target = ui.node("south");
                let request =
                    SemanticActionRequest::new(&ui.tree, target, SemanticsActions::ACTIVATE, None);
                ui.base.dispatch_semantic(
                    &mut ui.tree,
                    &mut ui.store,
                    root,
                    SeatId::PRIMARY,
                    request,
                );
                if ui.value("dial").as_str() != Some("south") {
                    return Err("explicit sector ignored");
                }
                expected[0] = None;
            }
            UiOp::Cancel(seat) => {
                ui.base.clear_radial_aim(&mut ui.tree, dial, root, seat);
                expected[seat.0 as usize] = None;
            }
            UiOp::ReloadRadialCapture => {
                let before = ui.value("dial").clone();
                let point = ui.center("dial");
                let id = PointerId::Mouse;
                let button = PointerButton::Primary;
                ui.dispatch(InputEvent::PointerDown { id, point, button });
                if ui.tree.pointer_capture(id).is_none() {
                    return Err("radial did not capture");
                }
                ui.set("dial_visible", false);
                ui.pump(0);
                if ui.base.state(dial).is_some() || ui.tree.pointer_capture(id).is_some() {
                    return Err("radial did not retire with its capture");
                }
                for event in [
                    InputEvent::PointerMove {
                        id,
                        point,
                        delta: [0.0; 2],
                    },
                    InputEvent::PointerUp { id, point, button },
                    InputEvent::PointerLeave { id },
                    InputEvent::PointerCancel { id },
                ] {
                    ui.dispatch(event);
                }
                ui.set("dial_visible", true);
                ui.pump(0);
                if ui.value("dial") != &UiValue::Null && ui.value("dial") != &before {
                    return Err("retired capture committed to a remounted radial");
                }
                expected = [None, None];
            }
            UiOp::RadioWrites => {
                ui.activate("edit_trigger", SeatId::PRIMARY);
                ui.pump(0);
                ui.set("show_two", true);
                ui.set("one", false);
                ui.set("two", false);
                ui.pump(0);
                ui.set("one", true);
                ui.set("two", true);
                ui.pump(0);
                let sum = ["one", "two"]
                    .iter()
                    .filter(|key| {
                        ui.tree
                            .pseudo_state(ui.node(key))
                            .contains(PseudoState::CHECKED)
                    })
                    .count();
                if sum != 1 {
                    return Err("radio projected more than one same-frame selection");
                }
                for key in ["one", "two"] {
                    let node = ui.node(key);
                    if ui.value(key).as_bool() != Some(true)
                        || ui.tree.pseudo_state(node).contains(PseudoState::CHECKED)
                            != ui
                                .tree
                                .semantic_flags(node)
                                .contains(SemanticsFlags::CHECKED)
                    {
                        return Err("radio projections diverged");
                    }
                }
                ui.key(KeyCode::Escape);
            }
            UiOp::RemoveWinner => {
                ui.activate("edit_trigger", SeatId::PRIMARY);
                ui.pump(0);
                ui.set("two", false);
                ui.set("show_two", true);
                ui.pump(0);
                ui.set("two", true);
                ui.pump(0);
                if !ui
                    .tree
                    .pseudo_state(ui.node("two"))
                    .contains(PseudoState::CHECKED)
                {
                    return Err("external write did not choose the new radio winner");
                }
                ui.set("show_two", false);
                ui.pump(0);
                if ui
                    .tree
                    .pseudo_state(ui.node("one"))
                    .contains(PseudoState::CHECKED)
                    != (ui.value("one").as_bool() == Some(true))
                {
                    return Err("retired winner did not reconcile the remaining canonical value");
                }
                ui.key(KeyCode::Escape);
            }
        }
    }
    Ok(())
}

#[test]
fn generated_radial_and_radio_sequences_shrink_on_invariant_failure() {
    use std::sync::atomic::{AtomicU64, Ordering};

    let alternate = SeatId(1);
    let alphabet = [
        UiOp::Aim(SeatId::PRIMARY, false),
        UiOp::Aim(alternate, true),
        UiOp::Confirm(alternate),
        UiOp::Confirm(SeatId::PRIMARY),
        UiOp::Explicit,
        UiOp::Cancel(alternate),
        UiOp::ReloadRadialCapture,
        UiOp::RadioWrites,
        UiOp::RemoveWinner,
    ];
    let next = AtomicU64::new(0);
    let workers = std::thread::available_parallelism()
        .map_or(4, |count| count.get().min(8))
        .min(24);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let alphabet = &alphabet;
            let next = &next;
            scope.spawn(move || {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= 24 {
                        break;
                    }
                    let mut random = seed;
                    let mut ops = alphabet.to_vec();
                    ops.extend((0..24).map(|_| {
                        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                        alphabet[(random >> 32) as usize % alphabet.len()]
                    }));
                    if let Err(issue) = replay(&ops) {
                        let minimal = shrink_ops(ops, |candidate| replay(candidate) == Err(issue));
                        panic!("{issue}: {minimal:?}");
                    }
                }
            });
        }
    });
}

#[derive(Clone, Copy, Debug)]
enum PanelOp {
    Open,
    Search,
    Hover,
    Wheel,
    RtlOpen,
    Tab,
    AcceptClose,
}

fn replay_panels(ops: &[PanelOp]) -> Result<(), &'static str> {
    let names = ["first", "second", "third"];
    let triggers = ["first_trigger", "second_trigger", "third_trigger"];
    let panels = ["first_panel", "second_panel", "third_panel"];
    let source = names.iter().fold(
        SOURCE.replace("col &surface(key: \"surface\"", "col &surface(key: \"surface\", direction: .rtl"),
        |source, name| {
            let controller = if *name == "first" { "MenuBar" } else { "Menu" };
            source.replace(
                &format!("menu &{name}(key: \"{name}\") @wire(headless::{controller}::Entry) as export part entry {{"),
                &format!(
                    "RequestedMenu &{name}(key: \"{name}\", open: {name}_open) @wire(headless::{controller}::Entry) as part entry = entry {{\n                    on open_change(open) => emit open_changed(open)"
                ),
            )
        },
    );
    let mut ui = Ui::new(&source);
    let mut depth = 0;
    let mut closing = None;
    let mut revision = 0;
    for &op in ops {
        if let Some(next) = closing {
            if matches!(op, PanelOp::AcceptClose) {
                let key = ui
                    .take_receipt(names[next], false)
                    .ok_or("close lost its receipt")?;
                revision += 1;
                if !ui.acknowledge(key, false, revision) {
                    return Err("close receipt was rejected");
                }
                if next == 0 {
                    closing = None;
                    depth = 0;
                    if ui.tree.focused() != Some(ui.node("after")) {
                        return Err("Tab did not leave the menu bar after close");
                    }
                } else {
                    closing = Some(next - 1);
                }
            }
        } else {
            let opening = match op {
                PanelOp::Open if depth == 0 => {
                    ui.activate(triggers[depth], SeatId::PRIMARY);
                    true
                }
                PanelOp::Hover if (1..3).contains(&depth) => {
                    ui.dispatch(InputEvent::PointerMove {
                        id: PointerId::Mouse,
                        point: ui.center(triggers[depth]),
                        delta: [18.0, 12.0],
                    });
                    ui.pump(180);
                    true
                }
                PanelOp::RtlOpen if (1..3).contains(&depth) => {
                    let _ = ui
                        .tree
                        .set_focus_in(ui.mount.root(), ui.node(triggers[depth]));
                    ui.key(KeyCode::Arrow(NavDirection::Left));
                    true
                }
                PanelOp::Search if depth == 1 => {
                    ui.pump(1000);
                    let _ = ui.tree.set_focus_in(ui.mount.root(), ui.node("check"));
                    ui.dispatch(InputEvent::TextCommit("recent".into()));
                    ui.key(KeyCode::Space);
                    if ui.tree.focused() != Some(ui.node("second_trigger"))
                        || ui.take_receipt("second", true).is_some()
                    {
                        return Err("typeahead ignored the submenu trigger or Space guard");
                    }
                    false
                }
                PanelOp::Wheel if depth == 3 => {
                    ui.dispatch(InputEvent::Wheel {
                        id: PointerId::Mouse,
                        point: ui.center("scroll"),
                        delta: [0.0, 24.0],
                        modifiers: Modifiers::default(),
                    });
                    ui.pump(250);
                    if ui.tree.scroll_offset(ui.node("scroll"))[1] <= 0.0 {
                        return Err("wheel did not reach the deep scroll panel");
                    }
                    false
                }
                PanelOp::Tab if depth != 0 => {
                    ui.key(KeyCode::Tab);
                    closing = Some(depth - 1);
                    false
                }
                _ => false,
            };
            if opening {
                let key = ui
                    .take_receipt(names[depth], true)
                    .ok_or("menu did not request open")?;
                revision += 1;
                if !ui.acknowledge(key, true, revision) {
                    return Err("open receipt was rejected");
                }
                depth += 1;
            }
        }
        if panels
            .iter()
            .enumerate()
            .any(|(index, panel)| ui.open(panel) != (index < depth))
        {
            return Err("live menu chain diverged before transaction completion");
        }
    }
    Ok(())
}

#[test]
fn generated_nested_menu_sequences_shrink_on_invariant_failure() {
    use PanelOp::{AcceptClose, Hover, Open, RtlOpen, Search, Tab, Wheel};
    let alphabet = [Open, Hover, Search, RtlOpen, Wheel, Tab, AcceptClose];
    for seed in 0..12_u64 {
        let mut random = seed;
        let mut ops = vec![
            Open,
            Search,
            Hover,
            RtlOpen,
            Wheel,
            Tab,
            AcceptClose,
            AcceptClose,
            AcceptClose,
        ];
        ops.extend((0..24).map(|_| {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            alphabet[(random >> 32) as usize % alphabet.len()]
        }));
        if let Err(issue) = replay_panels(&ops) {
            let minimal = shrink_ops(ops, |candidate| replay_panels(candidate) == Err(issue));
            panic!("{issue}: {minimal:?}");
        }
    }
}

fn shrink_ops<T: Copy>(mut ops: Vec<T>, fails: impl Fn(&[T]) -> bool) -> Vec<T> {
    let mut partitions = 2;
    while !ops.is_empty() {
        let chunk = ops.len().div_ceil(partitions);
        if let Some(candidate) = (0..ops.len()).step_by(chunk).find_map(|start| {
            let mut candidate = ops.clone();
            candidate.drain(start..(start + chunk).min(ops.len()));
            fails(&candidate).then_some(candidate)
        }) {
            ops = candidate;
            partitions = partitions.saturating_sub(1).max(2);
        } else if partitions >= ops.len() {
            break;
        } else {
            partitions = (partitions * 2).min(ops.len());
        }
    }
    ops
}
