//! Headless typewriter reveal controller over `fret-core` post-shaping `RevealLimit`.
//!
//! Keeps the complete string on the `text` part so wrapped multi-line dialogue never reflows
//! or jumps words mid-reveal, and reveals instantaneously when `reduced-motion` is enabled.

use crate::controls::ControlAdmission;
use crate::controls::props::TypedProps;
use std::time::Duration;

use fret_core::{
    ChangeSource, InputEvent, NodeId, PseudoState as P, SeatId, UiTree, WakeReason,
    behaviors::Interaction,
    input::{ControlKeys, KeyCode, PointerButton},
    semantics::{LiveRegion, SemanticsRole as R},
    text::{RevealLimit, RichToken, TextContent},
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
const OUTPUTS: &[&str] = &["data-state", "data-progress", "data-revealed-chars"];

pub(in crate::runtime) const REVEALED_CHARS: &str = "revealed_chars";
pub(in crate::runtime) const PROGRESS: &str = "progress";
pub(in crate::runtime) const REVEALING: &str = "revealing";
const TW_OUT_REVEALED_CHARS: u8 = 1 << 0;
const TW_OUT_PROGRESS: u8 = 1 << 1;
const TW_OUT_REVEALING: u8 = 1 << 2;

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
    revealed_graphemes: usize,
    visible_bytes: usize,
    chars_per_sec: f64,
    punctuation_pause: f64,
    paused: bool,
    reduced_motion: bool,
    until_next: Duration,
    deadline: Option<Duration>,
    completed_emitted: bool,
    output_mask: u8,
    pub(in crate::runtime) outputs_pending: bool,
    cached_outputs: Option<(i64, f64, bool)>,
}

impl Default for Typewriter {
    fn default() -> Self {
        Self {
            has_text_prop: false,
            text: SmolStr::default(),
            total_chars: 0,
            revealed_graphemes: 0,
            visible_bytes: 0,
            chars_per_sec: 30.0,
            punctuation_pause: 3.0,
            paused: false,
            reduced_motion: false,
            until_next: Duration::ZERO,
            deadline: None,
            completed_emitted: false,
            output_mask: 0,
            outputs_pending: false,
            cached_outputs: None,
        }
    }
}

impl Typewriter {
    pub(crate) fn configure(&mut self, prop: TypedProps<'_>, now: Duration) {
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

    pub(in crate::runtime) fn set_output_mask(
        &mut self,
        revealed_chars: bool,
        progress: bool,
        revealing: bool,
    ) {
        let next = (u8::from(revealed_chars) * TW_OUT_REVEALED_CHARS)
            | (u8::from(progress) * TW_OUT_PROGRESS)
            | (u8::from(revealing) * TW_OUT_REVEALING);
        let added = (next & !self.output_mask) != 0;
        self.output_mask = next;
        if added {
            self.outputs_pending = true;
            self.cached_outputs = None;
        }
        if next == 0 {
            self.outputs_pending = false;
            self.cached_outputs = None;
        }
    }

    pub(in crate::runtime) fn has_outputs(&self) -> bool {
        self.output_mask != 0
    }

    fn compute_outputs(
        total_chars: usize,
        revealed: usize,
        reduced_motion: bool,
    ) -> (i64, f64, bool) {
        let complete = reduced_motion || revealed >= total_chars;
        let revealed_chars = if complete { total_chars } else { revealed };
        let progress = if complete || total_chars == 0 {
            1.0
        } else {
            (revealed_chars as f64 / total_chars as f64).clamp(0.0, 1.0)
        };
        (
            i64::try_from(revealed_chars).unwrap_or(i64::MAX),
            progress,
            !complete,
        )
    }

    pub(in crate::runtime) fn outputs(&self, tree: &UiTree) -> (i64, f64, bool) {
        Self::compute_outputs(
            self.total_chars,
            self.revealed_graphemes,
            self.effective_reduced_motion(tree),
        )
    }

    pub(in crate::runtime) fn part_text<'a>(
        tree: &'a UiTree,
        control: &ControlState,
    ) -> Option<&'a str> {
        control
            .part(TEXT)
            .and_then(|node| tree.text_content(node))
            .map(TextContent::as_str)
    }

    pub(in crate::runtime) fn outputs_for_props(
        &self,
        tree: &UiTree,
        text_prop: Option<&str>,
        part_text: Option<&str>,
        reduced_motion_prop: Option<bool>,
    ) -> (i64, f64, bool) {
        let reduced = reduced_motion_prop.unwrap_or(self.reduced_motion) || tree.reduced_motion();
        if let Some(next_text) = text_prop {
            if !self.has_text_prop || next_text != self.text.as_str() {
                let total = fret_core::text::reveal_grapheme_count(next_text);
                return Self::compute_outputs(total, 0, reduced);
            }
        } else if self.has_text_prop {
            let source = part_text.unwrap_or("");
            if source != self.text.as_str() {
                let total = fret_core::text::reveal_grapheme_count(source);
                return Self::compute_outputs(total, 0, reduced);
            }
        } else if let Some(source) = part_text
            && source != self.text.as_str()
        {
            let total = fret_core::text::reveal_grapheme_count(source);
            return Self::compute_outputs(total, 0, reduced);
        }
        Self::compute_outputs(self.total_chars, self.revealed_graphemes, reduced)
    }

    pub(in crate::runtime) fn candidate_outputs(
        previous: Option<&Self>,
        tree: &UiTree,
        text_prop: Option<&str>,
        part_text: Option<&str>,
        reduced_motion: bool,
    ) -> (i64, f64, bool) {
        if let Some(prev) = previous {
            return prev.outputs_for_props(tree, text_prop, part_text, Some(reduced_motion));
        }
        let total = text_prop
            .or(part_text)
            .map_or(0, fret_core::text::reveal_grapheme_count);
        Self::compute_outputs(total, 0, reduced_motion || tree.reduced_motion())
    }

    pub(in crate::runtime) fn mark_outputs_if_changed(&mut self, tree: &UiTree) -> bool {
        if !self.has_outputs() {
            return false;
        }
        let next = self.outputs(tree);
        let prev = self.cached_outputs.replace(next);
        let changed = match prev {
            None => true,
            Some((prev_chars, prev_progress, prev_revealing)) => {
                ((self.output_mask & TW_OUT_REVEALED_CHARS) != 0 && prev_chars != next.0)
                    || ((self.output_mask & TW_OUT_PROGRESS) != 0
                        && prev_progress.to_bits() != next.1.to_bits())
                    || ((self.output_mask & TW_OUT_REVEALING) != 0 && prev_revealing != next.2)
            }
        };
        if changed {
            self.outputs_pending = true;
        }
        changed
    }

    pub(in crate::runtime) fn retained_output(&self, name: &str) -> Option<UiValue> {
        let (revealed, progress, revealing) = self.cached_outputs.unwrap_or_else(|| {
            Self::compute_outputs(
                self.total_chars,
                self.revealed_graphemes,
                self.reduced_motion,
            )
        });
        match name {
            REVEALED_CHARS if (self.output_mask & TW_OUT_REVEALED_CHARS) != 0 => {
                Some(UiValue::I64(revealed))
            }
            PROGRESS if (self.output_mask & TW_OUT_PROGRESS) != 0 => Some(UiValue::F64(progress)),
            REVEALING if (self.output_mask & TW_OUT_REVEALING) != 0 => {
                Some(UiValue::Bool(revealing))
            }
            _ => None,
        }
    }

    fn reset_for_line(&mut self, line: &str) {
        self.text = SmolStr::new(line);
        self.total_chars = fret_core::text::reveal_grapheme_count(line);
        self.revealed_graphemes = 0;
        self.visible_bytes = 0;
        self.completed_emitted = self.total_chars == 0;
        self.until_next = self.char_delay(1.0);
        self.deadline = None;
    }

    fn is_complete(&self) -> bool {
        self.revealed_graphemes >= self.total_chars
    }

    fn effective_reduced_motion(&self, tree: &UiTree) -> bool {
        self.reduced_motion || tree.reduced_motion()
    }

    fn finish(&mut self) -> bool {
        self.revealed_graphemes = self.total_chars;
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
        if grapheme == RichToken::JOINED_SLOT {
            return 1.0;
        }
        match grapheme.chars().next() {
            Some(RichToken::PLACEHOLDER) => 1.0,
            Some('.' | '!' | '?' | '…' | '。' | '．' | '！' | '？' | '؟' | '\n') => {
                self.punctuation_pause
            }
            Some(',' | ';' | ':' | '，' | '、' | '；' | '：' | '،' | '؛') => {
                (self.punctuation_pause * 0.65).max(1.0)
            }
            _ => 1.0,
        }
    }

    fn sync_from_text_part(&mut self, tree: &UiTree, text_node: Option<NodeId>) -> bool {
        if self.has_text_prop {
            return false;
        }
        let source = text_node
            .and_then(|node| tree.text_content(node))
            .map_or("", TextContent::as_str);
        if source != self.text.as_str() {
            self.reset_for_line(source);
            return true;
        }
        false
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
        let limit = if self.effective_reduced_motion(tree) || self.is_complete() {
            RevealLimit::All
        } else {
            RevealLimit::Chars(u32::try_from(self.revealed_graphemes).unwrap_or(u32::MAX))
        };
        let _ = tree.set_reveal_limit(text_node, limit);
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
            let ratio = self.revealed_graphemes as f64 / self.total_chars as f64;
            format_smolstr!("{ratio:.3}")
        };
        let revealed_chars = if complete {
            self.total_chars
        } else {
            self.revealed_graphemes
        };
        let revealed_chars = format_smolstr!("{revealed_chars}");
        let mut root_proj = Projection {
            state: Some(state),
            ..Projection::default()
        };
        root_proj.attr("data-progress", progress.clone());
        root_proj.attr("data-revealed-chars", revealed_chars.clone());
        root_proj.semantics.live = Some(LiveRegion::Polite);
        projector.project(tree, &SPEC, control.root, None, root_proj);

        if let Some(text_node) = control.part(TEXT) {
            let mut text_proj = Projection {
                state: Some(state),
                ..Projection::default()
            };
            text_proj.attr("data-progress", progress);
            text_proj.attr("data-revealed-chars", revealed_chars);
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
            let interactive =
                ControlAdmission::Semantic(surface).allows(tree, advance, Interaction::Activate);
            let mut adv_proj = Projection {
                state: Some(state),
                ..Projection::default()
            };
            for (part, visible) in [(SKIP_LABEL, !complete), (CONTINUE_LABEL, complete)] {
                if let Some(node) = control.part(part) {
                    tree.set_control_hidden(node, !visible);
                    if visible && let Some(text) = tree.text_content(node).map(TextContent::as_str)
                    {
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
        if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate) {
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
        if !ControlAdmission::Routed(surface, seat).allows(
            input.tree,
            target,
            Interaction::Activate,
        ) {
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
        let text_node = control.part(TEXT);
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return false;
        };
        tw.sync_from_text_part(tree, text_node);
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
        let completed_root = runtime.controls.get_mut(id).and_then(|control| {
            let root = control.root;
            let text_node = control.part(TEXT);
            let Behavior::Typewriter(tw) = &mut control.behavior else {
                return None;
            };
            tw.sync_from_text_part(tree, text_node);
            (tw.effective_reduced_motion(tree) && !tw.is_complete() && tw.finish()).then_some(root)
        });
        if let Some(root) = completed_root {
            Self::emit_programmatic_complete(runtime, tree, id, root);
        }
        Self::sync_deadline(runtime, tree, id);
    }

    pub(crate) fn refresh_timers(runtime: &mut BaseRuntime, tree: &mut UiTree) {
        let active: smallvec::SmallVec<[_; 8]> = runtime.active.revealing_typewriters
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
        let root = control.root;
        let text_node = control.part(TEXT);
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return;
        };
        tw.sync_from_text_part(tree, text_node);
        if tw.is_complete() || !tree.interaction_mount_live(root) {
            runtime.active.revealing_typewriters.remove(&id);
            runtime.timed.remove(&id);
            return;
        }
        // A paused reveal still responds to the surface's reduced-motion preference.
        runtime.active.revealing_typewriters.insert(id);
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
            .schedule_deadline(tree, id, root, WakeReason::Controller, deadline);
    }

    pub(crate) fn advance(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        let now = runtime.timed.now(tree);
        let Some(control) = runtime.controls.get_mut(id) else {
            return;
        };
        let root = control.root;
        let text_node = control.part(TEXT);
        let Behavior::Typewriter(tw) = &mut control.behavior else {
            return;
        };
        if tw.sync_from_text_part(tree, text_node) || tw.effective_reduced_motion(tree) {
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
            tw.revealed_graphemes += 1;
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

    /// Synchronizes a mounted `typewriter` control with direct `UiTree` updates on its `text` part
    /// (such as `TextContent::Rich` mutations), resetting progression when the text changes,
    /// updating `RevealLimit`, projecting state attributes, and arming its deadline schedule.
    pub fn sync_typewriter(&mut self, tree: &mut UiTree, id: ControlId) -> bool {
        if !matches!(
            self.controls.get(id).map(|control| &control.behavior),
            Some(Behavior::Typewriter(_))
        ) {
            return false;
        }
        self.project(tree, id);
        true
    }

    /// Returns the number of characters currently revealed by a `typewriter` control.
    pub fn typewriter_visible_chars(&self, id: ControlId) -> Option<usize> {
        match &self.controls.get(id)?.behavior {
            Behavior::Typewriter(tw) => Some(tw.revealed_graphemes),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use fret_core::{
        NodeId, NodeKind, UiAction, UiTree,
        text::{
            RevealLimit, RichText, RichToken, RichTokenPaint, RichTokenVisual, TextContent,
            TextSpan,
        },
    };
    use fret_data::{DataStore, parse_blueprint, patch::MountOptions, runtime::MountedBundle};
    use fret_render::Color;
    use smol_str::SmolStr;

    use crate::{BaseRuntime, ControlId};

    struct TypewriterFixture {
        tree: UiTree,
        store: DataStore,
        mount: MountedBundle,
        runtime: BaseRuntime,
        tw_root: NodeId,
        tw_text: NodeId,
        tw_id: ControlId,
    }

    impl TypewriterFixture {
        fn mount(source: &str, mut store: DataStore, tree_reduced_motion: bool) -> Self {
            let mut tree = UiTree::new();
            tree.set_reduced_motion(tree_reduced_motion);
            let mut runtime = BaseRuntime::default();
            let mount = runtime
                .mount(
                    &mut tree,
                    &mut store,
                    parse_blueprint(source).unwrap(),
                    "Main",
                    MountOptions::default(),
                )
                .unwrap();
            let root = mount.root();
            let tw_root = tree.find_by_key(root, "tw").unwrap();
            let tw_text = tree.find_by_key(root, "tw_text").unwrap();
            let tw_id = runtime.control(tw_root).unwrap();
            Self {
                tree,
                store,
                mount,
                runtime,
                tw_root,
                tw_text,
                tw_id,
            }
        }
    }

    fn styled_rich_with_joined_slot() -> (RichText, Vec<RichTokenPaint>) {
        let accent = Color::from_linear(0.95, 0.4, 0.2, 1.0);
        let token = RichToken::new(1, [16.0, 16.0], SmolStr::new_static("relic")).unwrap();
        let mut rich = RichText::new(SmolStr::new("Hi"));
        let mut semantic = String::from("Hi");
        token.append(&mut rich, &mut semantic);
        let next_text = smol_str::format_smolstr!("{}。", rich.text());
        rich = rich.with_text(next_text).with_spans(vec![
            TextSpan::new(0..2)
                .with_color(Some(accent))
                .with_link_id(Some(SmolStr::new_static("glossary.relic"))),
        ]);
        let paints = vec![RichTokenPaint::new(
            token.id(),
            RichTokenVisual::Keycap {
                caption: SmolStr::new_static("E"),
                fill: Color::BLACK,
                ink: Color::WHITE,
            },
        )];
        (rich, paints)
    }

    #[test]
    fn rich_text_with_spans_and_inline_boxes_reveals_without_clobbering_content() {
        let source = r#"@fret(1)
action done()
export component Main() {
    typewriter(key: "tw", speed: 10, punctuation_pause: 2.0) {
        on complete => emit done()
        text("", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
    }
}
"#;
        let TypewriterFixture {
            mut tree,
            mut store,
            mut mount,
            mut runtime,
            tw_root,
            tw_text,
            tw_id,
        } = TypewriterFixture::mount(source, DataStore::new(), false);

        // 1. Joined inline slot (`\u{2060}\u{FFFC}\u{2060}`) + styled link span + CJK stop: 4 units.
        let (rich, paints) = styled_rich_with_joined_slot();
        tree.set_rich_inline_text(tw_text, rich.clone(), "Hi relic。", paints)
            .unwrap();
        assert!(runtime.sync_typewriter(&mut tree, tw_id));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(0)
        );
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("revealing"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("0"));
        assert_eq!(tree.state_attr(tw_text, "data-revealed-chars"), Some("0"));
        assert!(matches!(
            tree.text_content(tw_text),
            Some(TextContent::Rich(current)) if current.as_ref() == &rich
        ));

        // Step 1..=3: 'H', 'i', and the joined inline box each advance in 100ms without stalling.
        for step in 1..=3 {
            runtime.advance(&mut tree, &mut store, step, Duration::from_millis(100));
            let expected_str = step.to_string();
            assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(step as usize));
            assert_eq!(
                tree.text_style(tw_text)
                    .map_or(RevealLimit::All, |style| style.reveal),
                RevealLimit::Chars(step as u32)
            );
            assert_eq!(
                tree.state_attr(tw_root, "data-revealed-chars"),
                Some(expected_str.as_str())
            );
            assert_eq!(
                tree.state_attr(tw_text, "data-revealed-chars"),
                Some(expected_str.as_str())
            );
            assert!(matches!(
                tree.text_content(tw_text),
                Some(TextContent::Rich(current)) if current.as_ref() == &rich
            ));
        }

        // Step 4: '。' completes the reveal and keeps RichText spans, link_id, and inline_boxes intact.
        runtime.advance(&mut tree, &mut store, 4, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(4));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::All
        );
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("complete"));
        assert_eq!(tree.state_attr(tw_root, "data-progress"), Some("1.000"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("4"));
        let Some(TextContent::Rich(preserved)) = tree.text_content(tw_text) else {
            panic!("expected TextContent::Rich to remain intact after reveal");
        };
        assert_eq!(preserved.as_ref(), &rich);
        assert_eq!(
            preserved.spans()[0].link_id().map(SmolStr::as_str),
            Some("glossary.relic")
        );
        assert_eq!(preserved.inline_boxes().len(), 1);
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert!(matches!(
            actions.as_slice(),
            [UiAction::Trigger { action, .. }]
                if store.action_interner().resolve(*action) == Some("done")
        ));

        // 2. Bare `\u{FFFC}` inline box plus CJK clause (`、`) and sentence (`。`) punctuation timing.
        let bare_text = format!("A、{}。B", RichToken::PLACEHOLDER);
        let placeholder_index = "A、".len();
        let bare_box = RichToken::new(2, [14.0, 14.0], SmolStr::new_static("gem"))
            .unwrap()
            .inline_box(placeholder_index);
        let bare_rich = RichText::new(bare_text.into()).with_inline_boxes(vec![bare_box]);
        tree.node_mut(tw_text)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(bare_rich.clone())))
            .unwrap();
        assert!(runtime.sync_typewriter(&mut tree, tw_id));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));

        // 100ms -> 'A' (1); next char '、' due after 100ms.
        runtime.advance(&mut tree, &mut store, 5, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(1));
        // 100ms -> '、' (2); CJK clause pause = 100ms * (2.0 * 0.65) = 130ms.
        runtime.advance(&mut tree, &mut store, 6, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(2));
        runtime.advance(&mut tree, &mut store, 7, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(2));
        // +30ms -> '\u{FFFC}' (3); inline box uses 1.0x delay (100ms), never stalling.
        runtime.advance(&mut tree, &mut store, 8, Duration::from_millis(30));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(3));
        // +100ms -> '。' (4); CJK sentence pause = 100ms * 2.0 = 200ms.
        runtime.advance(&mut tree, &mut store, 9, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(4));
        runtime.advance(&mut tree, &mut store, 10, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(4));
        // +100ms -> 'B' (5), complete!
        runtime.advance(&mut tree, &mut store, 11, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(5));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::All
        );
        assert!(matches!(
            tree.text_content(tw_text),
            Some(TextContent::Rich(current)) if current.as_ref() == &bare_rich
        ));
    }

    #[test]
    fn updating_rich_text_on_text_part_automatically_resets_reveal_progression() {
        let source = r#"@fret(1)
export component Main() {
    typewriter(key: "tw", speed: 10) {
        text("", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
    }
}
"#;
        let TypewriterFixture {
            mut tree,
            mut store,
            mut runtime,
            tw_root,
            tw_text,
            tw_id,
            ..
        } = TypewriterFixture::mount(source, DataStore::new(), false);

        let first = RichText::new(SmolStr::new_static("First")).with_spans(vec![
            TextSpan::new(0..5).with_color(Some(Color::from_linear(0.2, 0.7, 1.0, 1.0))),
        ]);
        tree.node_mut(tw_text)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(first)))
            .unwrap();
        assert!(runtime.sync_typewriter(&mut tree, tw_id));
        runtime.advance(&mut tree, &mut store, 1, Duration::from_millis(200));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(2));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("2"));

        // Restyling spans with the same underlying string preserves mid-reveal progress.
        let first_recolored = RichText::new(SmolStr::new_static("First")).with_spans(vec![
            TextSpan::new(0..5).with_color(Some(Color::from_linear(1.0, 0.8, 0.2, 1.0))),
        ]);
        tree.node_mut(tw_text)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(first_recolored)))
            .unwrap();
        runtime.advance(&mut tree, &mut store, 2, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(3));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("3"));

        // Replacing the text string mid-reveal resets automatically on advance without clobbering RichText.
        let second = RichText::new(SmolStr::new_static("Second!")).with_spans(vec![
            TextSpan::new(0..6).with_link_id(Some(SmolStr::new_static("glossary.second"))),
        ]);
        tree.node_mut(tw_text)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(second.clone())))
            .unwrap();
        runtime.advance(&mut tree, &mut store, 3, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(0)
        );
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("revealing"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("0"));
        assert!(matches!(
            tree.text_content(tw_text),
            Some(TextContent::Rich(current)) if current.as_ref() == &second
        ));

        runtime.advance(&mut tree, &mut store, 4, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(1));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(1)
        );
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("1"));

        // Completing and then swapping to a third rich line via `arm_typewriter` restarts cleanly.
        runtime.advance(&mut tree, &mut store, 5, Duration::from_secs(2));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(7));
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("complete"));

        let third = RichText::new(SmolStr::new_static("Third"));
        tree.node_mut(tw_text)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(third.clone())))
            .unwrap();
        runtime.arm_typewriter(&tree, tw_id);
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));
        runtime.advance(&mut tree, &mut store, 6, Duration::from_millis(100));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(1));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(1)
        );
        assert!(matches!(
            tree.text_content(tw_text),
            Some(TextContent::Rich(current)) if current.as_ref() == &third
        ));
    }

    #[test]
    fn reduced_motion_reveals_rich_text_completely_immediately() {
        let source_prop = r#"@fret(1)
action done()
export component Main() {
    typewriter(key: "tw", speed: 5, reduced_motion: true) {
        on complete => emit done()
        text("", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
    }
}
"#;
        let source_tree = r#"@fret(1)
action done()
export component Main() {
    typewriter(key: "tw", speed: 5) {
        on complete => emit done()
        text("", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
    }
}
"#;
        for (source, tree_reduced) in [(source_prop, false), (source_tree, true)] {
            let TypewriterFixture {
                mut tree,
                mut store,
                mut mount,
                mut runtime,
                tw_root,
                tw_text,
                tw_id,
            } = TypewriterFixture::mount(source, DataStore::new(), tree_reduced);
            let (rich, paints) = styled_rich_with_joined_slot();
            tree.set_rich_inline_text(tw_text, rich.clone(), "Hi relic。", paints)
                .unwrap();
            assert!(runtime.sync_typewriter(&mut tree, tw_id));
            assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(4));
            assert_eq!(
                tree.text_style(tw_text)
                    .map_or(RevealLimit::All, |style| style.reveal),
                RevealLimit::All
            );
            assert_eq!(tree.state_attr(tw_root, "data-state"), Some("complete"));
            assert_eq!(tree.state_attr(tw_root, "data-progress"), Some("1.000"));
            assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("4"));
            assert!(matches!(
                tree.text_content(tw_text),
                Some(TextContent::Rich(current)) if current.as_ref() == &rich
            ));
            let actions: Vec<_> = store
                .publish_frame(&mut tree, [&mut mount])
                .unwrap()
                .into_actions()
                .collect();
            assert!(matches!(
                actions.as_slice(),
                [UiAction::Trigger { action, .. }]
                    if store.action_interner().resolve(*action) == Some("done")
            ));
        }
    }

    #[test]
    fn plain_text_prop_behavior_remains_unchanged() {
        let source = r#"@fret(1)
extern line: String = "line"
export component Main() {
    typewriter(key: "tw", text: line, speed: 10) {
        text("placeholder", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
    }
}
"#;
        let mut store = DataStore::new();
        let line = store.path("line");
        assert!(store.set(line, "Hello".into()));
        let TypewriterFixture {
            mut tree,
            mut store,
            mut mount,
            mut runtime,
            tw_root,
            tw_text,
            tw_id,
        } = TypewriterFixture::mount(source, store, false);

        assert_eq!(
            tree.text_content(tw_text).map(TextContent::as_str),
            Some("Hello")
        );
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(0)
        );
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("revealing"));
        assert_eq!(tree.state_attr(tw_root, "data-progress"), Some("0.000"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("0"));

        runtime.advance(&mut tree, &mut store, 1, Duration::from_millis(200));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(2));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(2)
        );
        assert_eq!(tree.state_attr(tw_root, "data-progress"), Some("0.400"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("2"));

        assert!(store.set(line, "Go".into()));
        runtime.flush(&mut tree, &mut store, &mut mount).unwrap();
        assert_eq!(
            tree.text_content(tw_text).map(TextContent::as_str),
            Some("Go")
        );
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(0));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::Chars(0)
        );
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("0"));

        runtime.advance(&mut tree, &mut store, 2, Duration::from_millis(200));
        assert_eq!(runtime.typewriter_visible_chars(tw_id), Some(2));
        assert_eq!(
            tree.text_style(tw_text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::All
        );
        assert_eq!(tree.state_attr(tw_root, "data-state"), Some("complete"));
        assert_eq!(tree.state_attr(tw_root, "data-progress"), Some("1.000"));
        assert_eq!(tree.state_attr(tw_root, "data-revealed-chars"), Some("2"));
    }

    #[test]
    fn rich_skip_and_continue_labels_populate_advance_semantic_label() {
        let source = r#"@fret(1)
export component Main() {
    typewriter(key: "tw", text: "Hi", speed: 10) {
        text("", key: "tw_text", w: 200px) @wire(headless::Typewriter::Text) as part text
        row(key: "tw_advance", w: 80px, h: 24px) @wire(headless::Typewriter::Advance) as part advance {
            text("", key: "tw_skip") @wire(headless::Typewriter::SkipLabel) as part skip_label
            text("", key: "tw_continue") @wire(headless::Typewriter::ContinueLabel) as part continue_label
        }
    }
}
"#;
        let TypewriterFixture {
            mut tree,
            mut store,
            mount,
            mut runtime,
            tw_id,
            ..
        } = TypewriterFixture::mount(source, DataStore::new(), false);
        let root = mount.root();
        let tw_advance = tree.find_by_key(root, "tw_advance").unwrap();
        let tw_skip = tree.find_by_key(root, "tw_skip").unwrap();
        let tw_continue = tree.find_by_key(root, "tw_continue").unwrap();

        tree.node_mut(tw_skip)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(RichText::new(
                SmolStr::new_static("Skip line"),
            ))))
            .unwrap();
        tree.node_mut(tw_continue)
            .unwrap()
            .set_kind(NodeKind::RichText(Arc::new(RichText::new(
                SmolStr::new_static("Continue story"),
            ))))
            .unwrap();

        assert!(runtime.sync_typewriter(&mut tree, tw_id));
        assert_eq!(
            tree.control_semantics(tw_advance)
                .and_then(|sem| sem.label.as_deref()),
            Some("Skip line")
        );

        runtime.advance(&mut tree, &mut store, 1, Duration::from_secs(1));
        assert_eq!(
            tree.control_semantics(tw_advance)
                .and_then(|sem| sem.label.as_deref()),
            Some("Continue story")
        );
    }
}
