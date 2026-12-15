//! Headless typewriter reveal controller over `fret-core` post-shaping `visible_chars`.
//!
//! Keeps the complete string on the `text` part so wrapped multi-line dialogue never reflows
//! or jumps words mid-reveal, and reveals instantaneously when `reduced-motion` is enabled.

use crate::controls::props::TypedProps;
use std::time::Duration;

use fret_core::{
    ChangeSource, InputEvent, PseudoState as P, SeatId, UiTree, WakeReason,
    behaviors::Interaction,
    input::{ControlKeys, KeyCode, PointerButton},
    semantics::{LiveRegion, SemanticsRole as R},
    text::TextContent,
};
use fret_data::{
    UiValue,
    schema::{PropSpec, PropType},
};
use smol_str::{SmolStr, format_smolstr};

use crate::{
    BaseRuntime, ControlId, ControlKind, ControlPartSpec, ControlProjector, ControlSpec,
    ControlState, EditOrigin, PartCardinality, PartId,
    controls::Behavior,
    projector::Projection,
    registry::{action_port, project, schema_parts},
    runtime::{RoutedInput, within},
};

const TEXT: PartId = PartId("text");
const ADVANCE: PartId = PartId("advance");
const SKIP_LABEL: PartId = PartId("skip_label");
const CONTINUE_LABEL: PartId = PartId("continue_label");
const PARTS: [ControlPartSpec; 4] = [
    ControlPartSpec::new(SKIP_LABEL.0, PartCardinality::ZeroOrOne),
    ControlPartSpec::new(CONTINUE_LABEL.0, PartCardinality::ZeroOrOne),
    ControlPartSpec::new(TEXT.0, PartCardinality::ZeroOrOne),
    ControlPartSpec::new(ADVANCE.0, PartCardinality::ZeroOrOne),
];
const OUTPUTS: &[&str] = &["data-state", "data-progress"];

pub(crate) const SPEC: ControlSpec = ControlSpec {
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &[action_port("complete"), action_port("advance")],
    properties: &[
        PropSpec::new("text", PropType::Text),
        PropSpec::new("speed", PropType::Scalar),
        PropSpec::new("paused", PropType::Bool),
        PropSpec::new("reduced-motion", PropType::Bool),
        PropSpec::new("punctuation-pause", PropType::Scalar),
    ],
    projections: &[
        project(None, R::Group, P::empty(), OUTPUTS),
        project(Some(TEXT), R::Text, P::empty(), OUTPUTS),
        project(Some(ADVANCE), R::Button, P::empty(), &["data-state"]),
    ],
    visual_outputs: OUTPUTS,
    metadata: crate::spec::TagMetadata::RESETTABLE,
    ..ControlSpec::leaf("typewriter", ControlKind::Typewriter)
};

#[derive(Debug)]
pub(crate) struct Typewriter {
    has_text_prop: bool,
    text: SmolStr,
    total_chars: usize,
    visible_chars: usize,
    visible_bytes: usize,
    chars_per_sec: f64,
    punctuation_pause: f64,
    paused: bool,
    reduced_motion: bool,
    until_next: Duration,
    deadline: Option<Duration>,
    completed_emitted: bool,
}

impl Default for Typewriter {
    fn default() -> Self {
        Self {
            has_text_prop: false,
            text: SmolStr::default(),
            total_chars: 0,
            visible_chars: 0,
            visible_bytes: 0,
            chars_per_sec: 30.0,
            punctuation_pause: 3.0,
            paused: false,
            reduced_motion: false,
            until_next: Duration::ZERO,
            deadline: None,
            completed_emitted: false,
        }
    }
}

impl Typewriter {
    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>, now: Duration) {
        let prev_speed = self.chars_per_sec;
        let next_speed = prop
            .finite_f64("speed")
            .filter(|value| *value > 0.0)
            .unwrap_or(30.0);
        self.chars_per_sec = next_speed;
        self.punctuation_pause = prop
            .finite_f64("punctuation-pause")
            .filter(|value| *value >= 1.0)
            .unwrap_or(3.0);
        self.paused = prop.bool("paused", false);
        self.reduced_motion = prop.bool("reduced-motion", false);

        self.has_text_prop = prop
            .str("text", |next_text| {
                if !self.has_text_prop || next_text != self.text.as_str() {
                    self.reset_for_line(next_text);
                }
            })
            .is_some();
        let speed_changed = (next_speed - prev_speed).abs() > f64::EPSILON;
        if (self.paused || speed_changed)
            && let Some(deadline) = self.deadline.take()
        {
            self.until_next = deadline.saturating_sub(now);
        }
        if speed_changed {
            self.until_next = self.until_next.min(self.char_delay(1.0));
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        UiValue::Null
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        matches!(value, UiValue::Null | UiValue::Str(_))
    }

    fn reset_for_line(&mut self, line: &str) {
        self.text = SmolStr::new(line);
        self.total_chars = fret_core::text::reveal_grapheme_count(line);
        self.visible_chars = 0;
        self.visible_bytes = 0;
        self.completed_emitted = self.total_chars == 0;
        self.until_next = self.char_delay(1.0);
        self.deadline = None;
    }

    fn is_complete(&self) -> bool {
        self.visible_chars >= self.total_chars
    }

    fn effective_reduced_motion(&self, tree: &UiTree) -> bool {
        self.reduced_motion || tree.reduced_motion()
    }

    fn finish(&mut self) -> bool {
        self.visible_chars = self.total_chars;
        self.visible_bytes = self.text.len();
        self.until_next = Duration::ZERO;
        self.deadline = None;
        !std::mem::replace(&mut self.completed_emitted, true)
    }

    fn rebase_deadline(&mut self, old: Duration, now: Duration) {
        self.deadline = self
            .deadline
            .map(|deadline| now.saturating_add(deadline.saturating_sub(old)));
    }

    fn char_delay(&self, multiplier: f64) -> Duration {
        let secs = (multiplier / self.chars_per_sec.max(0.001)).max(0.0001);
        Duration::try_from_secs_f64(secs).unwrap_or(Duration::from_millis(33))
    }

    fn pause_multiplier(&self, grapheme: &str) -> f64 {
        if grapheme == "\r\n" {
            return self.punctuation_pause;
        }
        match grapheme.chars().next() {
            Some('.' | '!' | '?' | '…' | '。' | '！' | '？' | '؟' | '\n') => {
                self.punctuation_pause
            }
            Some(',' | ';' | ':' | '，' | '、' | '；' | '：' | '،' | '؛') => {
                (self.punctuation_pause * 0.65).max(1.0)
            }
            _ => 1.0,
        }
    }

    fn sync_text_node(&self, tree: &mut UiTree, control: &ControlState) {
        let Some(text_node) = control.part(TEXT) else {
            return;
        };
        if self.has_text_prop {
            let matches_text = matches!(
                tree.text_content(text_node),
                Some(TextContent::Plain(current)) if current == self.text.as_str()
            );
            if !matches_text {
                let _ = tree.set_text_authoritative(text_node, self.text.clone());
            }
        }
        let target_visible = if self.effective_reduced_motion(tree) || self.is_complete() {
            None
        } else {
            Some(u32::try_from(self.visible_chars).unwrap_or(u32::MAX))
        };
        if tree.text_style(text_node).and_then(|s| s.visible_chars) != target_visible
            && let Ok(mut node) = tree.node_mut(text_node)
        {
            let value = match target_visible {
                Some(count) => UiValue::I64(i64::from(count)),
                None => UiValue::Null,
            };
            let _ = node.apply_property("visible-chars", &value);
        }
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        self.sync_text_node(tree, control);
        let complete = self.effective_reduced_motion(tree) || self.is_complete();
        let state = if complete { "complete" } else { "revealing" };
        let progress = if complete || self.total_chars == 0 {
            SmolStr::new_inline("1.000")
        } else {
            let ratio = self.visible_chars as f64 / self.total_chars as f64;
            format_smolstr!("{ratio:.3}")
        };
        let mut root_proj = Projection {
            state: Some(state),
            ..Projection::default()
        };
        root_proj.attr("data-progress", progress.clone());
        root_proj.semantics.live = Some(LiveRegion::Polite);
        projector.project(tree, &SPEC, control.root, None, root_proj);

        if let Some(text_node) = control.part(TEXT) {
            let mut text_proj = Projection {
                state: Some(state),
                ..Projection::default()
            };
            text_proj.attr("data-progress", progress);
            projector.project(tree, &SPEC, text_node, Some(TEXT), text_proj);
        }
        if let Some(advance) = control.part(ADVANCE) {
            crate::projector::activation(
                tree,
                advance,
                fret_core::FocusMode::All,
                ControlKeys::SPACE.union(ControlKeys::ENTER),
            );
            let surface = tree.interaction_root(control.root);
            let interactive = tree.can_interact_for_seat(
                surface,
                SeatId::PRIMARY,
                advance,
                Interaction::Activate,
            );
            let mut adv_proj = Projection {
                state: Some(state),
                ..Projection::default()
            };
            for (part, visible) in [(SKIP_LABEL, !complete), (CONTINUE_LABEL, complete)] {
                if let Some(node) = control.part(part) {
                    tree.set_control_hidden(node, !visible);
                    if visible && let Some(TextContent::Plain(text)) = tree.text_content(node) {
                        adv_proj.semantics.label = Some(text.into());
                    }
                }
            }
            adv_proj.semantics.actions = crate::projector::activatable(interactive);
            projector.project(tree, &SPEC, advance, Some(ADVANCE), adv_proj);
        }
    }

    pub(in crate::runtime) fn activate_semantic(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        surface: fret_core::NodeId,
        target: fret_core::NodeId,
        seat: SeatId,
    ) -> bool {
        if !tree.can_interact_for_seat(surface, seat, target, Interaction::Activate) {
            return false;
        }
        Self::request_advance(
            runtime,
            tree,
            id,
            EditOrigin {
                target,
                surface,
                seat,
                source: ChangeSource::Programmatic,
            },
        )
    }

    pub(in crate::runtime) fn route(
        runtime: &mut BaseRuntime,
        id: ControlId,
        input: &mut RoutedInput<'_>,
    ) -> bool {
        if input.cleanup_only {
            return false;
        }

        let control = &runtime.controls[id];
        let focused = || {
            input
                .target
                .or(control.part(ADVANCE))
                .or(Some(control.root))
        };
        let target = match input.event {
            InputEvent::Confirm { .. }
            | InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            } => focused(),
            InputEvent::KeyDown { stroke, repeat } if stroke.key == KeyCode::Space => {
                return !input.composing
                    && !stroke.modifiers.shortcut()
                    && focused().is_some_and(|target| {
                        *repeat
                            || input.tree.begin_control_space_press_for_seat(
                                input.surface,
                                input.seat,
                                target,
                                stroke,
                            )
                    });
            }
            InputEvent::KeyUp { stroke } if stroke.key == KeyCode::Space => {
                input.tree.input_control_key()
            }
            InputEvent::KeyDown {
                stroke,
                repeat: false,
            } if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter)
                && !stroke.modifiers.shortcut()
                && !input.composing =>
            {
                focused()
            }
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => input.tree.input_activation().filter(|&target| {
                target == control.root
                    || [ADVANCE, TEXT].into_iter().any(|part| {
                        control
                            .part(part)
                            .is_some_and(|node| within(input.tree, target, node))
                    })
            }),
            _ => None,
        };
        let Some(target) = target else {
            return false;
        };
        let seat = input.seat;
        let source = match input.event {
            InputEvent::Confirm { device, .. } => device.source(),
            InputEvent::GamepadButton { .. } => ChangeSource::Gamepad,
            InputEvent::PointerUp { id, .. } => id.source(),
            _ => ChangeSource::Keyboard,
        };
        let surface = input.surface;
        if !input
            .tree
            .can_interact_for_seat(surface, seat, target, Interaction::Activate)
        {
            return false;
        }
        Self::request_advance(
            runtime,
            input.tree,
            id,
            EditOrigin {
                target,
                surface,
                seat,
                source,
            },
        );
        true
    }

    fn request_advance(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
    ) -> bool {
        let Some(control) = runtime.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return false;
        };
        let revealing = !tw.is_complete();
        let action = if !revealing || tw.effective_reduced_motion(tree) {
            if revealing {
                runtime.project(tree, id);
            }
            "advance"
        } else {
            tw.finish();
            "complete"
        };
        let _ = runtime.emit_control_action(tree, id, origin, action, None);
        if action == "complete" {
            runtime.project(tree, id);
        }
        true
    }

    pub(crate) fn sync_timer(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        if let Some(control) = runtime.controls.get_mut(id)
            && let Behavior::Typewriter(tw) = &mut control.behavior
            && tw.effective_reduced_motion(tree)
            && !tw.is_complete()
            && tw.finish()
        {
            let root = control.root;
            Self::emit_programmatic_complete(runtime, tree, id, root);
        }
        Self::sync_deadline(runtime, tree, id);
    }

    pub(crate) fn refresh_timers(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        let active: smallvec::SmallVec<[_; 8]> = runtime
            .revealing_typewriters
            .iter()
            .copied()
            .filter(|&id| {
                let control = &runtime.controls[id];
                matches!(&control.behavior, Behavior::Typewriter(tw) if tw.effective_reduced_motion(tree))
                    || !tree.interaction_mount_live(control.root)
            })
            .collect();
        for id in active {
            runtime.project(tree, id);
        }
    }

    fn sync_deadline(runtime: &mut BaseRuntime, tree: &UiTree, id: ControlId) {
        let Some(control) = runtime.controls.get_mut(id) else {
            return;
        };
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return;
        };
        if tw.is_complete() || !tree.interaction_mount_live(control.root) {
            runtime.revealing_typewriters.remove(&id);
            runtime.timed.remove(&id);
            return;
        }
        // A paused reveal still responds to the surface's reduced-motion preference.
        runtime.revealing_typewriters.insert(id);
        let reduced = tw.effective_reduced_motion(tree);
        if tw.paused && !reduced {
            runtime.timed.remove(&id);
            return;
        }
        let now = runtime.timed.now(tree);
        let deadline = if reduced {
            now
        } else {
            *tw.deadline
                .get_or_insert_with(|| now.saturating_add(tw.until_next))
        };
        runtime
            .timed
            .schedule_deadline(tree, id, control.root, WakeReason::Controller, deadline);
    }

    pub(crate) fn advance(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        let now = runtime.timed.now(tree);
        let Some(control) = runtime.controls.get_mut(id) else {
            return;
        };
        let root = control.root;
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return;
        };
        if tw.effective_reduced_motion(tree) {
            runtime.project(tree, id);
            return;
        }
        let Some(mut deadline) = tw.deadline.filter(|&deadline| now >= deadline) else {
            return;
        };
        while now >= deadline && !tw.is_complete() {
            let Some(grapheme) =
                fret_core::text::next_reveal_grapheme(&tw.text[tw.visible_bytes..])
            else {
                break;
            };
            let delay = tw.char_delay(tw.pause_multiplier(grapheme));
            tw.visible_bytes += grapheme.len();
            tw.visible_chars += 1;
            deadline = deadline.saturating_add(delay);
        }
        tw.deadline = Some(deadline);
        if tw.is_complete() && tw.finish() {
            Self::emit_programmatic_complete(runtime, tree, id, root);
        }
        runtime.project(tree, id);
    }

    fn emit_programmatic_complete(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        id: ControlId,
        root: fret_core::NodeId,
    ) {
        let surface = tree.interaction_root(root);
        if runtime
            .emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: root,
                    surface,
                    seat: SeatId::PRIMARY,
                    source: ChangeSource::Programmatic,
                },
                "complete",
                None,
            )
            .is_some()
        {
            let had_request = tree.has_anim_frame_request_for(root);
            tree.request_anim_frame(root);
            if runtime.defer_typewriter_wakes
                && !had_request
                && !runtime.deferred_typewriter_wakes.contains(&root)
            {
                runtime.deferred_typewriter_wakes.push(root);
            }
        }
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn rebase_typewriter_control(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        old: Duration,
        now: Duration,
    ) {
        if let Behavior::Typewriter(tw) = &mut self.controls[id].behavior {
            tw.rebase_deadline(old, now);
        }
        Typewriter::sync_deadline(self, tree, id);
    }

    /// Arms a mounted `typewriter` control's `OneShotDeadline` schedule immediately after mount/prop update.
    pub fn arm_typewriter(&mut self, tree: &UiTree, id: ControlId) {
        Typewriter::sync_deadline(self, tree, id);
    }

    /// Returns the number of characters currently revealed by a `typewriter` control.
    pub fn typewriter_visible_chars(&self, id: ControlId) -> Option<usize> {
        match &self.controls.get(id)?.behavior {
            Behavior::Typewriter(tw) => Some(tw.visible_chars),
            _ => None,
        }
    }
}
