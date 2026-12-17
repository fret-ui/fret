use std::sync::Arc;

use rustc_hash::FxHashMap;
use smol_str::SmolStr;

use super::{
    KeyBinding, KeyChord, Keymap, KeymapBindingToken, ShortcutStroke, WhenExpr, WhenOperand,
};
use crate::{
    ActionId, CommandRegistry, KeyCode, KeyStroke, Modifiers, NavDirection, ShortcutPlatform,
    UiValue,
};

impl ShortcutPlatform {
    /// Windows uses the Control keyboard convention.
    #[allow(non_upper_case_globals)]
    pub const Windows: Self = Self::Control;
    /// Linux uses the Control keyboard convention.
    #[allow(non_upper_case_globals)]
    pub const Linux: Self = Self::Control;
}

impl KeyStroke {
    /// Formats a single logical or physical key with its held modifiers.
    pub fn label(&self, platform: ShortcutPlatform) -> String {
        crate::input::keys::shortcut_label([self.clone()], platform)
    }

    /// Individual keycaps in platform display order, excluding lock state.
    pub fn keycaps(&self, platform: ShortcutPlatform) -> Vec<SmolStr> {
        let mut caps = Vec::new();
        self.append_keycaps(platform, &mut caps);
        caps
    }

    fn append_keycaps(&self, platform: ShortcutPlatform, caps: &mut Vec<SmolStr>) {
        for (held, mac, pc) in [
            (self.modifiers.ctrl, "⌃", "Ctrl"),
            (self.modifiers.alt, "⌥", "Alt"),
            (self.modifiers.shift, "⇧", "Shift"),
            (self.modifiers.meta, "⌘", "Meta"),
        ] {
            if held {
                caps.push(
                    if platform == ShortcutPlatform::MacOs {
                        mac
                    } else {
                        pc
                    }
                    .into(),
                );
            }
        }
        let key = Self {
            modifiers: Modifiers::default(),
            ..self.clone()
        };
        caps.push(key.label(platform).into());
    }
}

impl KeyChord {
    /// Keycaps in stroke order. Each stroke contributes its modifiers followed by its key.
    pub fn keycaps(&self, platform: ShortcutPlatform) -> Vec<SmolStr> {
        let mut caps = Vec::new();
        for stroke in self.strokes() {
            stroke
                .resolved(platform)
                .append_keycaps(platform, &mut caps);
        }
        caps
    }

    /// Parses space-separated display hints such as `Primary+K Primary+C`, `⌥⇧P` or `F2`.
    /// Free-form controller labels remain display-only.
    pub fn from_hint(hint: &str) -> Option<Self> {
        let strokes = hint
            .split_whitespace()
            .map(parse_stroke)
            .collect::<Option<Box<[_]>>>()?;
        Self::try_from(strokes).ok()
    }
}

fn parse_stroke(mut text: &str) -> Option<ShortcutStroke> {
    let mut modifiers = Modifiers::default();
    let mut primary = false;
    while let Some(symbol @ ('⌃' | '⌥' | '⇧' | '⌘')) = text.chars().next() {
        match symbol {
            '⌃' => modifiers.ctrl = true,
            '⌥' => modifiers.alt = true,
            '⇧' => modifiers.shift = true,
            _ => modifiers.meta = true,
        }
        text = &text[symbol.len_utf8()..];
    }
    while let Some((modifier, rest)) = text.split_once('+')
        && !modifier.is_empty()
    {
        match modifier.to_ascii_lowercase().as_str() {
            "primary" | "cmdorctrl" => primary = true,
            "control" | "ctrl" => modifiers.ctrl = true,
            "alt" | "opt" | "option" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "meta" | "cmd" | "command" | "super" | "win" => modifiers.meta = true,
            _ => return None,
        }
        text = rest;
    }
    let key = match text {
        "↑" => KeyCode::Arrow(NavDirection::Up),
        "↓" => KeyCode::Arrow(NavDirection::Down),
        "←" => KeyCode::Arrow(NavDirection::Left),
        "→" => KeyCode::Arrow(NavDirection::Right),
        _ if text.eq_ignore_ascii_case("Esc") => KeyCode::Escape,
        _ if text.eq_ignore_ascii_case("Menu") => KeyCode::ContextMenu,
        _ if text.chars().count() == 1 => KeyCode::Character(text.into()),
        _ if text.starts_with(['F', 'f']) => KeyCode::Function(text[1..].parse().ok()?),
        _ => KeyCode::from_name(text)?,
    };
    Some(ShortcutStroke {
        stroke: KeyStroke::logical(key, modifiers),
        primary,
    })
}

/// Origin of an entry in a shortcut inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutOwner {
    /// Text editing or selection in Core.
    BuiltinText,
    /// Focus, activation or dismissal in Core.
    BuiltinNavigation,
    /// Host binding registered in a keymap.
    KeymapBinding,
    /// Controller shortcut documented on a command descriptor.
    CommandHint,
}

/// A shortcut declaration captured with its effective chord and original scope.
#[derive(Debug, Clone)]
pub struct ShortcutEntry {
    owner: ShortcutOwner,
    action: Option<ActionId>,
    label: SmolStr,
    hint: Option<SmolStr>,
    chord: Option<KeyChord>,
    binding: Option<Box<(KeymapBindingToken, KeyBinding)>>,
    when: Option<Arc<WhenExpr>>,
    editor_only: bool,
}

impl ShortcutEntry {
    /// Source of this shortcut.
    pub fn owner(&self) -> ShortcutOwner {
        self.owner
    }
    /// Command or host action, absent for Core defaults.
    pub fn action(&self) -> Option<ActionId> {
        self.action
    }
    /// Operation name or command label. An unregistered host action uses an empty label.
    pub fn label(&self) -> &str {
        &self.label
    }
    /// Original hint text, including free-form labels that cannot collide as chords.
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }
    /// Effective chord after remapping, absent for opaque display hints.
    pub fn chord(&self) -> Option<&KeyChord> {
        self.chord.as_ref()
    }
    /// Exact host registration token, including for otherwise identical bindings.
    pub fn token(&self) -> Option<KeymapBindingToken> {
        self.binding.as_ref().map(|pair| pair.0)
    }
    /// Original host declaration including its tag, route, arguments and layer.
    pub fn binding(&self) -> Option<&KeyBinding> {
        self.binding.as_ref().map(|pair| &pair.1)
    }
    /// Original bounded condition of the host binding.
    pub fn when(&self) -> Option<&WhenExpr> {
        self.when.as_deref()
    }

    fn overlaps(&self, other: &Self) -> bool {
        if self.editor_only
            && other
                .binding()
                .is_some_and(|binding| !binding.allow_in_text_input)
            || other.editor_only
                && self
                    .binding()
                    .is_some_and(|binding| !binding.allow_in_text_input)
        {
            return false;
        }
        match (self.when(), other.when()) {
            (Some(left), Some(right)) => !disjoint(left, false, right, false),
            _ => true,
        }
    }
}

/// Two declarations that may claim the same complete, platform-resolved sequence.
#[derive(Debug, Clone, Copy)]
pub struct ShortcutConflict<'a> {
    first: &'a ShortcutEntry,
    second: &'a ShortcutEntry,
    strokes: &'a [KeyStroke],
}

impl<'a> ShortcutConflict<'a> {
    /// Earlier catalog entry, independent of dispatch priority.
    pub fn first(&self) -> &'a ShortcutEntry {
        self.first
    }
    /// Later catalog entry.
    pub fn second(&self) -> &'a ShortcutEntry {
        self.second
    }
    /// Shared sequence with primary modifiers resolved, locks cleared and characters folded.
    pub fn strokes(&self) -> &'a [KeyStroke] {
        self.strokes
    }
}

/// Platform-specific inventory for diagnostics. Rebuild after changing registrations or remaps.
#[derive(Debug)]
pub struct ShortcutCatalog {
    platform: ShortcutPlatform,
    entries: Vec<ShortcutEntry>,
    sequences: FxHashMap<Vec<KeyStroke>, Vec<usize>>,
}

impl ShortcutCatalog {
    /// Starts with the platform's built-in editing and navigation shortcuts.
    pub fn new(platform: ShortcutPlatform) -> Self {
        let mut catalog = Self {
            platform,
            entries: Vec::new(),
            sequences: FxHashMap::default(),
        };
        catalog.builtins();
        catalog
    }

    /// Collects Core defaults, live host bindings in registration order and hints in action order.
    pub fn from_sources(
        platform: ShortcutPlatform,
        map: &Keymap,
        commands: &CommandRegistry,
    ) -> Self {
        let mut catalog = Self::new(platform);
        for host in &map.commands.host_bindings {
            let binding = &host.binding;
            let when = match binding.when {
                Some(id) => {
                    let Some((_, expr)) = map.when_exprs.get(&id) else {
                        continue;
                    };
                    Some(Arc::clone(expr))
                }
                None => None,
            };
            let command = commands.get(binding.action);
            if host.registered && command.is_none() {
                continue;
            }
            catalog.insert(ShortcutEntry {
                owner: ShortcutOwner::KeymapBinding,
                action: Some(binding.action),
                label: command
                    .map(|descriptor| descriptor.label.clone())
                    .unwrap_or_default(),
                hint: None,
                chord: Some(
                    commands
                        .shortcut(binding.action)
                        .unwrap_or(&binding.chord)
                        .clone(),
                ),
                binding: Some(Box::new((host.token, binding.clone()))),
                when,
                editor_only: false,
            });
        }
        for command in commands.iter() {
            if let Some(hint) = command.shortcut_hint() {
                catalog.insert(ShortcutEntry {
                    owner: ShortcutOwner::CommandHint,
                    action: Some(command.action),
                    label: command.label.clone(),
                    hint: Some(hint.into()),
                    chord: KeyChord::from_hint(hint),
                    binding: None,
                    when: None,
                    editor_only: false,
                });
            }
        }
        catalog
    }

    /// All declarations including hints that have no machine-readable chord.
    pub fn entries(&self) -> &[ShortcutEntry] {
        &self.entries
    }

    /// Potential conflicts in declaration order. Prefixes are distinct from complete chords.
    /// Route tags accumulate through ancestors and openers, so distinct tags can coexist.
    /// Unknown predicates and dynamic command availability are treated conservatively.
    pub fn conflicts(&self) -> Vec<ShortcutConflict<'_>> {
        let mut pairs = Vec::new();
        for (strokes, indices) in &self.sequences {
            for (position, &later) in indices.iter().enumerate() {
                for &earlier in &indices[..position] {
                    if self.entries[earlier].overlaps(&self.entries[later]) {
                        pairs.push((later, earlier, strokes));
                    }
                }
            }
        }
        pairs.sort_unstable_by_key(|&(later, earlier, _)| (later, earlier));
        pairs
            .into_iter()
            .map(|(later, earlier, strokes)| ShortcutConflict {
                first: &self.entries[earlier],
                second: &self.entries[later],
                strokes,
            })
            .collect()
    }

    fn insert(&mut self, entry: ShortcutEntry) {
        if let Some(chord) = entry.chord() {
            let strokes = chord
                .strokes()
                .iter()
                .map(|stroke| {
                    let mut key = stroke.resolved(self.platform);
                    key.modifiers = key.modifiers.without_locks();
                    if key.physical_key.is_some() {
                        key.key = KeyCode::Unidentified;
                    } else if let KeyCode::Character(text) = &key.key {
                        key.key = KeyCode::Character(text.to_lowercase().into());
                    }
                    key
                })
                .collect();
            self.sequences
                .entry(strokes)
                .or_default()
                .push(self.entries.len());
        }
        self.entries.push(entry);
    }

    fn builtins(&mut self) {
        use KeyCode::{
            Arrow, Backspace, ContextMenu, Delete, End, Enter, Escape, Function, Home, NumpadEnter,
            PageDown, PageUp, Space, Tab,
        };
        use NavDirection::{Down, Left, Right, Up};
        use ShortcutOwner::{BuiltinNavigation, BuiltinText};
        let primary = self.platform.primary_modifiers();
        let mac = self.platform == ShortcutPlatform::MacOs;
        let plain = Modifiers::default();
        let control = Modifiers {
            ctrl: true,
            ..plain
        };
        let word = if mac {
            Modifiers { alt: true, ..plain }
        } else {
            control
        };
        let mut add = |owner, label: &str, key, modifiers, editor_only| {
            self.insert(ShortcutEntry {
                owner,
                label: label.into(),
                action: None,
                hint: None,
                chord: Some(KeyChord::single(KeyStroke::logical(key, modifiers))),
                binding: None,
                when: None,
                editor_only,
            });
        };
        let letter = |text: &str| KeyCode::Character(text.into());
        for (key, label, editor_only) in [
            ("a", "Select all", false),
            ("c", "Copy", false),
            ("x", "Cut", true),
            ("v", "Paste", true),
            ("z", "Undo", true),
        ] {
            add(BuiltinText, label, letter(key), primary, editor_only);
        }
        add(
            BuiltinText,
            "Redo",
            letter("z"),
            Modifiers {
                shift: true,
                ..primary
            },
            true,
        );
        if !mac {
            add(BuiltinText, "Redo", letter("y"), primary, true);
        }
        add(BuiltinNavigation, "Context menu", ContextMenu, plain, false);
        add(
            BuiltinNavigation,
            "Context menu",
            Function(10),
            Modifiers {
                shift: true,
                ..plain
            },
            false,
        );
        for shift in [false, true] {
            let mods = Modifiers { shift, ..plain };
            add(
                BuiltinNavigation,
                if shift {
                    "Previous focus"
                } else {
                    "Next focus"
                },
                Tab,
                mods,
                false,
            );
            add(BuiltinNavigation, "Cancel", Escape, mods, false);
            add(BuiltinNavigation, "Activate", Space, mods, false);
            for key in [Enter, NumpadEnter] {
                add(BuiltinNavigation, "Activate", key.clone(), mods, false);
                add(
                    BuiltinText,
                    "Submit",
                    key,
                    Modifiers { shift, ..primary },
                    true,
                );
            }
            for key in [
                Home,
                End,
                PageUp,
                PageDown,
                Arrow(Up),
                Arrow(Down),
                Arrow(Left),
                Arrow(Right),
            ] {
                add(BuiltinNavigation, "Navigate", key, mods, false);
            }
            for key in [Home, End] {
                for modifiers in [
                    control,
                    Modifiers {
                        meta: true,
                        ..plain
                    },
                ] {
                    add(
                        BuiltinText,
                        "Document boundary",
                        key.clone(),
                        Modifiers { shift, ..modifiers },
                        false,
                    );
                }
            }
            for key in [Backspace, Delete] {
                add(BuiltinText, "Delete", key.clone(), mods, true);
                add(
                    BuiltinText,
                    "Delete word",
                    key.clone(),
                    Modifiers { shift, ..word },
                    true,
                );
                if mac {
                    add(
                        BuiltinText,
                        "Delete to line edge",
                        key,
                        Modifiers { shift, ..primary },
                        true,
                    );
                }
            }
            for key in [Arrow(Left), Arrow(Right)] {
                add(
                    BuiltinText,
                    "Word boundary",
                    key,
                    Modifiers { shift, ..word },
                    false,
                );
            }
            if mac {
                for key in [Arrow(Up), Arrow(Down)] {
                    add(
                        BuiltinText,
                        "Paragraph boundary",
                        key,
                        Modifiers { shift, ..word },
                        true,
                    );
                }
                for key in [Arrow(Up), Arrow(Down), Arrow(Left), Arrow(Right)] {
                    add(
                        BuiltinText,
                        "Line or document boundary",
                        key,
                        Modifiers { shift, ..primary },
                        false,
                    );
                }
                for key in ["a", "e", "b", "f", "p", "n", "v"] {
                    add(
                        BuiltinText,
                        "Move caret",
                        letter(key),
                        Modifiers { shift, ..control },
                        false,
                    );
                }
            }
        }
        if mac {
            for key in ["h", "d", "k"] {
                add(BuiltinText, "Delete", letter(key), control, true);
            }
        }
    }
}

fn disjoint(left: &WhenExpr, negate_left: bool, right: &WhenExpr, negate_right: bool) -> bool {
    use WhenExpr::{And, Not, Or};
    if left == right {
        return negate_left != negate_right;
    }
    match left {
        Not(inner) => return disjoint(inner, !negate_left, right, negate_right),
        And(first, second) | Or(first, second) => {
            let excludes = |expr| disjoint(expr, negate_left, right, negate_right);
            return if matches!(left, And(..)) != negate_left {
                excludes(first) || excludes(second)
            } else {
                excludes(first) && excludes(second)
            };
        }
        _ => {}
    }
    if matches!(right, Not(_) | And(..) | Or(..)) {
        return disjoint(right, negate_right, left, negate_left);
    }
    let (Some(left), Some(right)) = (
        comparison(left, negate_left),
        comparison(right, negate_right),
    ) else {
        return false;
    };
    if left.0 != right.0 {
        return false;
    }
    if left.1 == right.1 {
        return left.2 & right.2 == 0;
    }
    let (WhenOperand::Value(first), WhenOperand::Value(second)) = (left.1, right.1) else {
        return false;
    };
    let ordering = match (first, second) {
        (UiValue::I64(first), UiValue::I64(second)) => first.cmp(second),
        (UiValue::U64(first), UiValue::U64(second)) => first.cmp(second),
        (UiValue::F64(first), UiValue::F64(second)) if first == second => {
            return left.2 & right.2 == 0;
        }
        (UiValue::F64(first), UiValue::F64(second)) => first.total_cmp(second),
        (UiValue::Bool(first), UiValue::Bool(second)) => first.cmp(second),
        (UiValue::Str(first), UiValue::Str(second)) => first.cmp(second),
        _ => return true,
    };
    let (lower, upper) = if ordering.is_lt() {
        (left.2, right.2)
    } else {
        (right.2, left.2)
    };
    lower & GREATER == 0 && upper & LESS == 0
}

const LESS: u8 = 1;
const EQUAL: u8 = 2;
const GREATER: u8 = 4;

fn comparison(expr: &WhenExpr, negated: bool) -> Option<(&WhenOperand, &WhenOperand, u8)> {
    use WhenExpr::*;
    let (left, right, mask) = match expr {
        Eq(left, right) => (left, right, EQUAL),
        Ne(left, right) => (left, right, LESS | GREATER),
        Lt(left, right) => (left, right, LESS),
        Le(left, right) => (left, right, LESS | EQUAL),
        Gt(left, right) => (left, right, GREATER),
        Ge(left, right) => (left, right, GREATER | EQUAL),
        _ => return None,
    };
    let mask = if negated {
        mask ^ (LESS | EQUAL | GREATER)
    } else {
        mask
    };
    if matches!(left, WhenOperand::Value(_)) {
        Some((
            right,
            left,
            (mask & LESS) << 2 | (mask & EQUAL) | (mask & GREATER) >> 2,
        ))
    } else {
        Some((left, right, mask))
    }
}
