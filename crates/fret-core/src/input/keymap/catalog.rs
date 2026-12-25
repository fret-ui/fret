use std::sync::Arc;

use rustc_hash::FxHashMap;
use smol_str::SmolStr;

use super::{
    KeyBinding, KeyChord, KeyRoutePolicy, Keymap, KeymapBindingToken, ShortcutStroke, WhenExpr,
    WhenOperand,
};
use crate::{
    ActionId, CommandRegistry, ContextTag, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    PhysicalKey, ShortcutPlatform, UiTree,
};

impl ShortcutPlatform {
    /// Windows uses the Control keyboard convention.
    #[allow(non_upper_case_globals)]
    pub const Windows: Self = Self::Control;
    /// Linux uses the Control keyboard convention.
    #[allow(non_upper_case_globals)]
    pub const Linux: Self = Self::Control;
}

struct ShortcutModifier {
    aria: &'static str,
    mac_name: &'static str,
    mac_cap: &'static str,
    pc_cap: &'static str,
}

fn shortcut_modifiers(modifiers: Modifiers) -> impl Iterator<Item = ShortcutModifier> {
    [
        (modifiers.ctrl, "Control", "Control", "⌃", "Ctrl"),
        (modifiers.alt, "Alt", "Option", "⌥", "Alt"),
        (modifiers.shift, "Shift", "Shift", "⇧", "Shift"),
        (modifiers.meta, "Meta", "Command", "⌘", "Meta"),
    ]
    .into_iter()
    .filter_map(|(held, aria, mac_name, mac_cap, pc_cap)| {
        held.then_some(ShortcutModifier {
            aria,
            mac_name,
            mac_cap,
            pc_cap,
        })
    })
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
        for modifier in shortcut_modifiers(self.modifiers) {
            caps.push(if platform == ShortcutPlatform::MacOs {
                modifier.mac_cap.into()
            } else {
                modifier.pc_cap.into()
            });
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

    /// Joins the keycaps for display, keeping sequential strokes separated by a space.
    pub fn keycap_label(&self, platform: ShortcutPlatform) -> String {
        let mut caption = String::new();
        let mut caps = self.keycaps(platform).into_iter();
        for stroke in self.strokes() {
            if !caption.is_empty() {
                caption.push(' ');
            }
            let count = shortcut_modifiers(stroke.modifiers_for(platform)).count() + 1;
            for (index, cap) in caps.by_ref().take(count).enumerate() {
                if index != 0 && platform != ShortcutPlatform::MacOs {
                    caption.push('+');
                }
                caption.push_str(&cap);
            }
        }
        caption
    }

    /// Formats a single stroke for `aria-keyshortcuts`. ARIA uses spaces to separate
    /// alternative shortcuts, so sequential chords have no such representation.
    pub fn aria_keyshortcuts(&self, platform: ShortcutPlatform) -> Option<String> {
        let [stroke] = self.strokes() else {
            return None;
        };
        let key = stroke.stroke.key.aria_shortcut_name()?;
        let mut shortcut = String::new();
        for modifier in shortcut_modifiers(stroke.modifiers_for(platform)) {
            shortcut.push_str(modifier.aria);
            shortcut.push('+');
        }
        shortcut.push_str(&key);
        Some(shortcut)
    }

    /// Formats a spoken chord with caller-supplied names for modifiers and logical keys.
    /// Printable characters and function keys can use their logical names directly.
    pub fn spoken_label<'a>(
        &self,
        platform: ShortcutPlatform,
        sequence_separator: &str,
        mut localize: impl FnMut(&str) -> Option<&'a str>,
    ) -> Option<String> {
        let mut label = String::new();
        for (index, stroke) in self.strokes().iter().enumerate() {
            if index != 0 {
                label.push_str(sequence_separator);
            }
            for modifier in shortcut_modifiers(stroke.modifiers_for(platform)) {
                let name = if platform == ShortcutPlatform::MacOs {
                    modifier.mac_name
                } else {
                    modifier.aria
                };
                label.push_str(localize(name)?);
                label.push(' ');
            }
            let key = stroke.stroke.key.shortcut_name()?;
            label.push_str(localize(&key).unwrap_or(&key));
        }
        Some(label)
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
    let key = match text.to_ascii_lowercase().as_str() {
        "arrowup" | "↑" => KeyCode::Arrow(NavDirection::Up),
        "arrowdown" | "↓" => KeyCode::Arrow(NavDirection::Down),
        "arrowleft" | "←" => KeyCode::Arrow(NavDirection::Left),
        "arrowright" | "→" => KeyCode::Arrow(NavDirection::Right),
        "arrowupleft" | "↖" => KeyCode::Arrow(NavDirection::UpLeft),
        "arrowupright" | "↗" => KeyCode::Arrow(NavDirection::UpRight),
        "arrowdownleft" | "↙" => KeyCode::Arrow(NavDirection::DownLeft),
        "arrowdownright" | "↘" => KeyCode::Arrow(NavDirection::DownRight),
        "esc" => KeyCode::Escape,
        "menu" => KeyCode::ContextMenu,
        "plus" => KeyCode::Character("+".into()),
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
    /// Binding installed on this mount root.
    MountedBinding(NodeId),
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
    binding: Option<Box<(Option<KeymapBindingToken>, KeyBinding)>>,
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
        self.binding.as_ref().and_then(|pair| pair.0)
    }
    /// Original host or mounted declaration including its tag, route, arguments and layer.
    pub fn binding(&self) -> Option<&KeyBinding> {
        self.binding.as_ref().map(|pair| &pair.1)
    }
    /// Original bounded condition of the binding.
    pub fn when(&self) -> Option<&WhenExpr> {
        self.when.as_deref()
    }

    fn is_hover_routable(&self) -> bool {
        self.binding()
            .is_some_and(|binding| binding.route == KeyRoutePolicy::HoverThenFocus)
            && self.chord().is_some_and(|chord| {
                !chord
                    .strokes()
                    .iter()
                    .any(|stroke| stroke.stroke.key.is_gamepad())
            })
    }

    fn overlaps(&self, other: &Self, catalog: &ShortcutCatalog) -> bool {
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
        // Hover and focus may read different values for the same context slot.
        // Gamepad chords never dispatch on the hover route at runtime.
        if self.is_hover_routable() || other.is_hover_routable() {
            return true;
        }
        if let (ShortcutOwner::MountedBinding(left), ShortcutOwner::MountedBinding(right)) =
            (self.owner, other.owner)
            && let (Some(first), Some(second)) = (
                catalog.mount_routes.get(&left),
                catalog.mount_routes.get(&right),
            )
            && !first.contains(&right)
            && !second.contains(&left)
        {
            return false;
        }
        if let (Some(left), Some(right)) = (
            self.binding().and_then(|binding| binding.context.as_ref()),
            other.binding().and_then(|binding| binding.context.as_ref()),
        ) && left != right
            && catalog
                .exclusive_tags
                .iter()
                .any(|group| group.contains(left) && group.contains(right))
        {
            return false;
        }
        match (self.when(), other.when()) {
            (Some(left), Some(right)) => !disjoint(left, false, right, false),
            _ => true,
        }
    }
}

/// Classification of a detected shortcut conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutConflictKind {
    /// Two declarations claim the exact same resolved sequence in overlapping scopes.
    ExactDuplicate,
    /// One declaration's resolved sequence is a strict prefix of another declaration in
    /// overlapping scopes, introducing chord disambiguation latency or ambiguity.
    PrefixShadow,
    /// A declaration collides with or shadows a built-in Core text or navigation shortcut.
    BuiltinShadow,
}

/// A classified conflict between two catalog declarations.
#[derive(Debug, Clone, Copy)]
pub struct DetailedShortcutConflict<'a> {
    first: &'a ShortcutEntry,
    second: &'a ShortcutEntry,
    kind: ShortcutConflictKind,
    shared_prefix: &'a [KeyStroke],
}

impl<'a> DetailedShortcutConflict<'a> {
    /// Earlier catalog entry, independent of dispatch priority.
    pub fn first(&self) -> &'a ShortcutEntry {
        self.first
    }
    /// Later catalog entry.
    pub fn second(&self) -> &'a ShortcutEntry {
        self.second
    }
    /// Conflict classification distinguishing duplicates, prefix shadows, and built-in shadows.
    pub fn kind(&self) -> ShortcutConflictKind {
        self.kind
    }
    /// Shared resolved prefix common to both declarations.
    pub fn shared_prefix(&self) -> &'a [KeyStroke] {
        self.shared_prefix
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
    /// Earlier sequence with primary modifiers resolved, locks cleared and characters folded.
    pub fn strokes(&self) -> &'a [KeyStroke] {
        self.strokes
    }
}

#[derive(Debug)]
struct ResolvedSequence {
    entry: usize,
    strokes: Box<[KeyStroke]>,
}

/// Platform-specific inventory for diagnostics. Rebuild after changing registrations or remaps.
#[derive(Debug)]
pub struct ShortcutCatalog {
    platform: ShortcutPlatform,
    entries: Vec<ShortcutEntry>,
    sequences: FxHashMap<Vec<Modifiers>, Vec<ResolvedSequence>>,
    prefix_buckets: FxHashMap<Modifiers, Vec<ResolvedSequence>>,
    mount_routes: FxHashMap<NodeId, Vec<NodeId>>,
    exclusive_tags: Vec<Vec<ContextTag>>,
}

impl ShortcutCatalog {
    /// Starts with the platform's built-in editing and navigation shortcuts.
    pub fn new(platform: ShortcutPlatform) -> Self {
        let mut catalog = Self {
            platform,
            entries: Vec::new(),
            sequences: FxHashMap::default(),
            prefix_buckets: FxHashMap::default(),
            mount_routes: FxHashMap::default(),
            exclusive_tags: Vec::new(),
        };
        catalog.builtins();
        catalog
    }

    /// Collects Core defaults, host bindings, live mounts in installation order and hints in action order.
    pub fn from_sources(
        platform: ShortcutPlatform,
        map: &Keymap,
        commands: &CommandRegistry,
    ) -> Self {
        let mut catalog = Self::new(platform);
        let mut mounts: Vec<_> = map
            .mounts
            .iter()
            .filter(|(_, mount)| mount.is_live())
            .collect();
        mounts.sort_unstable_by_key(|(_, mount)| mount.revision);
        let hosts = map.commands.host_bindings.iter().map(|host| {
            (
                ShortcutOwner::KeymapBinding,
                Some(host.token),
                &host.binding,
                host.registered,
            )
        });
        let mounted = mounts.into_iter().flat_map(|(&root, mount)| {
            mount
                .bindings
                .iter()
                .map(move |binding| (ShortcutOwner::MountedBinding(root), None, binding, true))
        });
        for (owner, token, binding, registered) in hosts.chain(mounted) {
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
            if registered && command.is_none() {
                continue;
            }
            catalog.insert(ShortcutEntry {
                owner,
                action: Some(binding.action),
                label: command
                    .map(|descriptor| descriptor.label.clone())
                    .unwrap_or_default(),
                hint: None,
                chord: Some(binding.effective_chord(commands).clone()),
                binding: Some(Box::new((token, binding.clone()))),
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

    /// Snapshots mounted ancestors and active layer openers. Rebuild after reparenting or
    /// changing presentations. Without a tree, distinct mounts may share a route.
    pub fn from_sources_with_tree(platform: ShortcutPlatform, tree: &UiTree) -> Self {
        let map = tree.keymap();
        let mut catalog = Self::from_sources(platform, map, tree.commands());
        for (&root, mount) in &map.mounts {
            if !mount.is_live() {
                continue;
            }
            let surface = tree.interaction_root(root);
            let mut route = Vec::new();
            let mut push = |node: NodeId| {
                if map.mounts.get(&node).is_some_and(|m| m.is_live()) && !route.contains(&node) {
                    route.push(node);
                }
            };
            // Mirror runtime `keymap_route`: stop at overlay/layer roots rather than walking
            // declared DOM ancestors above an overlay, then follow captured opener chains.
            for node in tree.routed_ancestors(surface, root) {
                push(node);
            }
            if let Some(layer) = tree.routed_layer_scope(surface, root) {
                for opener in tree.layer_command_contexts(layer.node) {
                    for context in std::iter::successors(Some(opener), |ctx| ctx.opener()) {
                        for node in tree.routed_ancestors(context.surface, context.target) {
                            push(node);
                        }
                        push(context.surface);
                    }
                }
                push(surface);
            }
            catalog.mount_routes.insert(root, route);
        }
        catalog
    }

    /// Declares a host guarantee that at most one of these tags can occur on a single
    /// route, including ancestors and openers. Each call adds an independent group.
    pub fn with_exclusive_tags(mut self, tags: impl IntoIterator<Item = ContextTag>) -> Self {
        self.exclusive_tags.push(tags.into_iter().collect());
        self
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
        for sequences in self.sequences.values() {
            for (position, later) in sequences.iter().enumerate() {
                for earlier in &sequences[..position] {
                    if earlier
                        .strokes
                        .iter()
                        .zip(later.strokes.iter())
                        .all(|(a, b)| strokes_overlap(a, b))
                        && self.entries[earlier.entry].overlaps(&self.entries[later.entry], self)
                    {
                        pairs.push((later.entry, earlier.entry, earlier.strokes.as_ref()));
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

    /// Detailed conflicts in declaration order, including exact duplicates, multi-key prefix
    /// shadows (such as `Ctrl+K` vs `Ctrl+K Ctrl+S`), and built-in Core shortcut shadows.
    ///
    /// Without an explicit keyboard layout map, layout-dependent physical key positions are
    /// matched conservatively against logical character keys so non-US layouts (such as AZERTY
    /// HID `0x04` producing `q`) are not missed. Call [`Self::conflicts_detailed_with_layout`]
    /// when the active host keyboard layout is known.
    pub fn conflicts_detailed(&self) -> Vec<DetailedShortcutConflict<'_>> {
        self.conflicts_detailed_inner(None)
    }

    /// Detailed conflicts evaluated against an explicit keyboard layout mapping from logical
    /// characters to their physical USB HID key positions.
    pub fn conflicts_detailed_with_layout(
        &self,
        physical_for_char: impl Fn(char) -> Option<PhysicalKey>,
    ) -> Vec<DetailedShortcutConflict<'_>> {
        self.conflicts_detailed_inner(Some(&physical_for_char))
    }

    fn conflicts_detailed_inner(
        &self,
        layout: Option<&dyn Fn(char) -> Option<PhysicalKey>>,
    ) -> Vec<DetailedShortcutConflict<'_>> {
        let is_builtin = |owner: ShortcutOwner| {
            matches!(
                owner,
                ShortcutOwner::BuiltinText | ShortcutOwner::BuiltinNavigation
            )
        };
        let mut pairs = Vec::new();
        for bucket in self.prefix_buckets.values() {
            for (position, later) in bucket.iter().enumerate() {
                for earlier in &bucket[..position] {
                    let shared_len = earlier.strokes.len().min(later.strokes.len());
                    if shared_len == 0 {
                        continue;
                    }
                    let overlaps_prefix = earlier.strokes[..shared_len]
                        .iter()
                        .zip(&later.strokes[..shared_len])
                        .all(|(a, b)| strokes_overlap_for_layout(a, b, layout));
                    if !overlaps_prefix
                        || !self.entries[earlier.entry].overlaps(&self.entries[later.entry], self)
                    {
                        continue;
                    }
                    let kind = if is_builtin(self.entries[earlier.entry].owner)
                        || is_builtin(self.entries[later.entry].owner)
                    {
                        ShortcutConflictKind::BuiltinShadow
                    } else if earlier.strokes.len() == later.strokes.len() {
                        ShortcutConflictKind::ExactDuplicate
                    } else {
                        ShortcutConflictKind::PrefixShadow
                    };
                    let shared_prefix = if earlier.strokes.len() <= later.strokes.len() {
                        earlier.strokes.as_ref()
                    } else {
                        later.strokes.as_ref()
                    };
                    pairs.push((later.entry, earlier.entry, kind, shared_prefix));
                }
            }
        }
        pairs.sort_unstable_by_key(|&(later, earlier, _, _)| (later, earlier));
        pairs
            .into_iter()
            .map(
                |(later, earlier, kind, shared_prefix)| DetailedShortcutConflict {
                    first: &self.entries[earlier],
                    second: &self.entries[later],
                    kind,
                    shared_prefix,
                },
            )
            .collect()
    }

    fn insert(&mut self, entry: ShortcutEntry) {
        if let Some(chord) = entry.chord() {
            let strokes: Box<[_]> = chord
                .strokes()
                .iter()
                .map(|stroke| {
                    let mut key = stroke.resolved(self.platform);
                    key.modifiers = key.modifiers.without_locks();
                    if let KeyCode::Character(text) = &key.key {
                        key.key = KeyCode::Character(
                            text.chars()
                                .flat_map(char::to_lowercase)
                                .collect::<String>()
                                .into(),
                        );
                    }
                    key
                })
                .collect();
            let entry_index = self.entries.len();
            if let Some(first) = strokes.first() {
                self.prefix_buckets
                    .entry(first.modifiers)
                    .or_default()
                    .push(ResolvedSequence {
                        entry: entry_index,
                        strokes: strokes.clone(),
                    });
            }
            self.sequences
                .entry(strokes.iter().map(|stroke| stroke.modifiers).collect())
                .or_default()
                .push(ResolvedSequence {
                    entry: entry_index,
                    strokes,
                });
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

// The bucket already fixes the held modifiers and chord length. Dispatch matching
// is directional (dead keys and keypad aliases), so try either stroke as the event.
fn strokes_overlap(left: &KeyStroke, right: &KeyStroke) -> bool {
    if left.modifiers.without_locks() != right.modifiers.without_locks() {
        return false;
    }
    if left.matches(right) || right.matches(left) {
        return true;
    }
    let (physical, logical) = match (left.physical_key, right.physical_key) {
        (Some(position), None) => (position, &right.key),
        (None, Some(position)) => (position, &left.key),
        _ => return false,
    };
    // A physical declaration can omit the logical character supplied by the host.
    let ascii = match logical {
        KeyCode::Character(text) if text.len() == 1 => text.as_bytes()[0],
        KeyCode::Space => b' ',
        _ => return false,
    };
    PhysicalKey::from_ascii(ascii) == Some(physical)
}

fn is_layout_character_physical(key: PhysicalKey) -> bool {
    matches!(key.0, 0x04..=0x27 | 0x2d..=0x38 | 0x64 | 0x87..=0x8b)
}

fn strokes_overlap_for_layout(
    left: &KeyStroke,
    right: &KeyStroke,
    layout: Option<&dyn Fn(char) -> Option<PhysicalKey>>,
) -> bool {
    if left.modifiers.without_locks() != right.modifiers.without_locks() {
        return false;
    }
    if left.matches(right) || right.matches(left) {
        return true;
    }
    let (physical, logical) = match (left.physical_key, right.physical_key) {
        (Some(position), None) => (position, &right.key),
        (None, Some(position)) => (position, &left.key),
        _ => return false,
    };
    match logical {
        KeyCode::Space => physical == PhysicalKey(0x2c),
        KeyCode::Character(text) => {
            if let Some(map) = layout {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => {
                        map(ch) == Some(physical)
                            || ch
                                .to_lowercase()
                                .next()
                                .is_some_and(|lower| map(lower) == Some(physical))
                    }
                    _ => false,
                }
            } else {
                is_layout_character_physical(physical)
            }
        }
        KeyCode::Dead(Some(ch)) => {
            if let Some(map) = layout {
                map(*ch) == Some(physical)
                    || ch
                        .to_lowercase()
                        .next()
                        .is_some_and(|lower| map(lower) == Some(physical))
            } else {
                is_layout_character_physical(physical)
            }
        }
        _ => false,
    }
}

const LESS: u8 = 1;
const EQUAL: u8 = 2;
const GREATER: u8 = 4;
const ALL_ORDERS: u8 = LESS | EQUAL | GREATER;

const MAX_SAT_NODES: usize = 256;
const MAX_SAT_DEPTH: usize = 32;
const MAX_SAT_BRANCHES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanonicalCmp {
    Eq,
    Lt,
    Gt,
}

impl CanonicalCmp {
    fn from_mask(mask: u8) -> Option<(Self, bool)> {
        match mask {
            EQUAL => Some((Self::Eq, false)),
            m if m == LESS | GREATER => Some((Self::Eq, true)),
            LESS => Some((Self::Lt, false)),
            m if m == GREATER | EQUAL => Some((Self::Lt, true)),
            GREATER => Some((Self::Gt, false)),
            m if m == LESS | EQUAL => Some((Self::Gt, true)),
            _ => None,
        }
    }

    fn mask(self, truth: bool) -> u8 {
        let positive = match self {
            Self::Eq => EQUAL,
            Self::Lt => LESS,
            Self::Gt => GREATER,
        };
        if truth {
            positive
        } else {
            positive ^ ALL_ORDERS
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum BoolNode {
    Const(bool),
    Atom(usize),
    Not(usize),
    And(usize, usize),
    Or(usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
enum SatAtom<'a> {
    Defined(&'a crate::ContextKey),
    SlotValue {
        slot: &'a crate::ContextKey,
        value: &'a crate::UiValue,
        cmp: CanonicalCmp,
    },
    SlotPair {
        left: &'a crate::ContextKey,
        right: &'a crate::ContextKey,
        cmp: CanonicalCmp,
    },
    Opaque(&'a WhenExpr),
}

struct SatBuilder<'a> {
    nodes: Vec<BoolNode>,
    atoms: Vec<SatAtom<'a>>,
}

impl<'a> SatBuilder<'a> {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            atoms: Vec::new(),
        }
    }

    fn push(&mut self, node: BoolNode) -> Result<usize, ()> {
        if self.nodes.len() >= MAX_SAT_NODES {
            return Err(());
        }
        let id = self.nodes.len();
        self.nodes.push(node);
        Ok(id)
    }

    fn atom(&mut self, atom: SatAtom<'a>) -> Result<usize, ()> {
        let index = match self.atoms.iter().position(|existing| existing == &atom) {
            Some(index) => index,
            None => {
                if self.atoms.len() >= MAX_SAT_NODES {
                    return Err(());
                }
                let index = self.atoms.len();
                self.atoms.push(atom);
                index
            }
        };
        self.push(BoolNode::Atom(index))
    }

    fn lower(&mut self, expr: &'a WhenExpr, depth: usize) -> Result<usize, ()> {
        use WhenExpr::*;
        if depth > MAX_SAT_DEPTH {
            return Err(());
        }
        match expr {
            Defined(key) => self.atom(SatAtom::Defined(key)),
            Not(inner) => {
                let child = self.lower(inner, depth + 1)?;
                self.push(BoolNode::Not(child))
            }
            And(left, right) => {
                let l = self.lower(left, depth + 1)?;
                let r = self.lower(right, depth + 1)?;
                self.push(BoolNode::And(l, r))
            }
            Or(left, right) => {
                let l = self.lower(left, depth + 1)?;
                let r = self.lower(right, depth + 1)?;
                self.push(BoolNode::Or(l, r))
            }
            Eq(left, right)
            | Ne(left, right)
            | Lt(left, right)
            | Le(left, right)
            | Gt(left, right)
            | Ge(left, right) => {
                let raw_mask = match expr {
                    Eq(..) => EQUAL,
                    Ne(..) => LESS | GREATER,
                    Lt(..) => LESS,
                    Le(..) => LESS | EQUAL,
                    Gt(..) => GREATER,
                    Ge(..) => GREATER | EQUAL,
                    _ => unreachable!(),
                };
                self.lower_comparison(expr, left, right, raw_mask)
            }
        }
    }

    fn lower_comparison(
        &mut self,
        expr: &'a WhenExpr,
        left: &'a WhenOperand,
        right: &'a WhenOperand,
        raw_mask: u8,
    ) -> Result<usize, ()> {
        let order_only = raw_mask != EQUAL && raw_mask != (LESS | GREATER);
        match (left, right) {
            (WhenOperand::Value(a), WhenOperand::Value(b)) => {
                let Some(ord) = super::when::value_order(a, b) else {
                    return self.atom(SatAtom::Opaque(expr));
                };
                if order_only && matches!(a, crate::UiValue::Null | crate::UiValue::Bool(_)) {
                    return self.atom(SatAtom::Opaque(expr));
                }
                let bit = match ord {
                    std::cmp::Ordering::Less => LESS,
                    std::cmp::Ordering::Equal => EQUAL,
                    std::cmp::Ordering::Greater => GREATER,
                };
                self.push(BoolNode::Const(raw_mask & bit != 0))
            }
            (WhenOperand::Slot(slot), WhenOperand::Value(value)) => {
                self.lower_slot_value(expr, slot, value, raw_mask, order_only)
            }
            (WhenOperand::Value(value), WhenOperand::Slot(slot)) => {
                let flipped = flip_mask(raw_mask);
                self.lower_slot_value(expr, slot, value, flipped, order_only)
            }
            (WhenOperand::Slot(a), WhenOperand::Slot(b)) => {
                if a == b {
                    return self.push(BoolNode::Const(raw_mask & EQUAL != 0));
                }
                let (first, second, mask) = if a.0 <= b.0 {
                    (a, b, raw_mask)
                } else {
                    (b, a, flip_mask(raw_mask))
                };
                let Some((cmp, negated)) = CanonicalCmp::from_mask(mask) else {
                    return self.atom(SatAtom::Opaque(expr));
                };
                let node = self.atom(SatAtom::SlotPair {
                    left: first,
                    right: second,
                    cmp,
                })?;
                if negated {
                    self.push(BoolNode::Not(node))
                } else {
                    Ok(node)
                }
            }
        }
    }

    fn lower_slot_value(
        &mut self,
        expr: &'a WhenExpr,
        slot: &'a crate::ContextKey,
        value: &'a crate::UiValue,
        mask: u8,
        order_only: bool,
    ) -> Result<usize, ()> {
        if super::when::value_order(value, value).is_none()
            || (order_only && matches!(value, crate::UiValue::Null | crate::UiValue::Bool(_)))
        {
            return self.atom(SatAtom::Opaque(expr));
        }
        let Some((cmp, negated)) = CanonicalCmp::from_mask(mask) else {
            return self.atom(SatAtom::Opaque(expr));
        };
        let node = self.atom(SatAtom::SlotValue { slot, value, cmp })?;
        if negated {
            self.push(BoolNode::Not(node))
        } else {
            Ok(node)
        }
    }
}

fn flip_mask(mask: u8) -> u8 {
    ((mask & LESS) << 2) | (mask & EQUAL) | ((mask & GREATER) >> 2)
}

fn disjoint(left: &WhenExpr, negate_left: bool, right: &WhenExpr, negate_right: bool) -> bool {
    let Ok((builder, root)) = (|| -> Result<_, ()> {
        let mut builder = SatBuilder::new();
        let mut l = builder.lower(left, 0)?;
        if negate_left {
            l = builder.push(BoolNode::Not(l))?;
        }
        let mut r = builder.lower(right, 0)?;
        if negate_right {
            r = builder.push(BoolNode::Not(r))?;
        }
        let root = builder.push(BoolNode::And(l, r))?;
        Ok((builder, root))
    })() else {
        return false;
    };
    let mut assignment = vec![None; builder.atoms.len()];
    let mut forced = vec![None; builder.nodes.len()];
    forced[root] = Some(true);
    let mut budget = MAX_SAT_BRANCHES;
    match sat_solve(
        root,
        &builder.nodes,
        &builder.atoms,
        &mut assignment,
        &mut forced,
        &mut budget,
    ) {
        Ok(false) => true,
        Ok(true) | Err(()) => false,
    }
}

/// Returns `Ok(true)` when a consistent satisfying assignment exists, `Ok(false)` when
/// proven unsatisfiable, or `Err(())` when the deterministic branch budget is exhausted.
fn sat_solve(
    root: usize,
    nodes: &[BoolNode],
    atoms: &[SatAtom<'_>],
    assignment: &mut [Option<bool>],
    forced: &mut [Option<bool>],
    budget: &mut usize,
) -> Result<bool, ()> {
    let mut eval = vec![None; nodes.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (index, &node) in nodes.iter().enumerate() {
            eval[index] = match node {
                BoolNode::Const(value) => Some(value),
                BoolNode::Atom(atom) => assignment[atom],
                BoolNode::Not(child) => eval[child].map(|v| !v),
                BoolNode::And(a, b) => match (eval[a], eval[b]) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                },
                BoolNode::Or(a, b) => match (eval[a], eval[b]) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                },
            };
        }
        for index in (0..nodes.len()).rev() {
            let Some(req) = forced[index] else {
                continue;
            };
            if eval[index] == Some(!req) {
                return Ok(false);
            }
            let mut set_forced = |target: usize, value: bool| -> Result<(), ()> {
                match forced[target] {
                    Some(existing) if existing != value => Err(()),
                    Some(_) => Ok(()),
                    None => {
                        forced[target] = Some(value);
                        changed = true;
                        Ok(())
                    }
                }
            };
            let ok = match nodes[index] {
                BoolNode::Const(value) => {
                    if value == req {
                        Ok(())
                    } else {
                        Err(())
                    }
                }
                BoolNode::Atom(atom) => match assignment[atom] {
                    Some(existing) if existing != req => Err(()),
                    Some(_) => Ok(()),
                    None => {
                        assignment[atom] = Some(req);
                        changed = true;
                        Ok(())
                    }
                },
                BoolNode::Not(child) => set_forced(child, !req),
                BoolNode::And(a, b) => {
                    if req {
                        set_forced(a, true).and_then(|()| set_forced(b, true))
                    } else if eval[a] == Some(true) {
                        set_forced(b, false)
                    } else if eval[b] == Some(true) {
                        set_forced(a, false)
                    } else {
                        Ok(())
                    }
                }
                BoolNode::Or(a, b) => {
                    if !req {
                        set_forced(a, false).and_then(|()| set_forced(b, false))
                    } else if eval[a] == Some(false) {
                        set_forced(b, true)
                    } else if eval[b] == Some(false) {
                        set_forced(a, true)
                    } else {
                        Ok(())
                    }
                }
            };
            if ok.is_err() {
                return Ok(false);
            }
        }
    }
    if !theory_consistent(atoms, assignment) {
        return Ok(false);
    }
    match eval[root] {
        Some(false) => return Ok(false),
        Some(true) => return Ok(true),
        None => {}
    }
    let Some(branch_atom) = pick_branch_atom(root, nodes, &eval, assignment) else {
        return Ok(true);
    };
    if *budget == 0 {
        return Err(());
    }
    *budget -= 1;
    let saved_assignment = assignment.to_vec();
    let saved_forced = forced.to_vec();
    assignment[branch_atom] = Some(true);
    if sat_solve(root, nodes, atoms, assignment, forced, budget)? {
        return Ok(true);
    }
    assignment.copy_from_slice(&saved_assignment);
    forced.copy_from_slice(&saved_forced);
    assignment[branch_atom] = Some(false);
    sat_solve(root, nodes, atoms, assignment, forced, budget)
}

fn pick_branch_atom(
    node: usize,
    nodes: &[BoolNode],
    eval: &[Option<bool>],
    assignment: &[Option<bool>],
) -> Option<usize> {
    if eval[node].is_some() {
        return None;
    }
    match nodes[node] {
        BoolNode::Const(_) => None,
        BoolNode::Atom(atom) => assignment[atom].is_none().then_some(atom),
        BoolNode::Not(child) => pick_branch_atom(child, nodes, eval, assignment),
        BoolNode::And(a, b) | BoolNode::Or(a, b) => pick_branch_atom(a, nodes, eval, assignment)
            .or_else(|| pick_branch_atom(b, nodes, eval, assignment)),
    }
}

fn theory_consistent(atoms: &[SatAtom<'_>], assignment: &[Option<bool>]) -> bool {
    let mut slot_constraints: Vec<(&crate::ContextKey, Vec<(&crate::UiValue, u8)>)> = Vec::new();
    let mut pair_masks: Vec<(&crate::ContextKey, &crate::ContextKey, u8)> = Vec::new();
    for (atom, truth) in atoms.iter().zip(assignment.iter().copied()) {
        let Some(truth) = truth else {
            continue;
        };
        match *atom {
            SatAtom::SlotValue { slot, value, cmp } => {
                let mask = cmp.mask(truth);
                if let Some((_, list)) = slot_constraints.iter_mut().find(|(s, _)| *s == slot) {
                    list.push((value, mask));
                } else {
                    slot_constraints.push((slot, vec![(value, mask)]));
                }
            }
            SatAtom::SlotPair { left, right, cmp } => {
                let mask = cmp.mask(truth);
                if let Some((_, _, existing)) = pair_masks
                    .iter_mut()
                    .find(|(l, r, _)| *l == left && *r == right)
                {
                    *existing &= mask;
                    if *existing == 0 {
                        return false;
                    }
                } else {
                    pair_masks.push((left, right, mask));
                }
            }
            SatAtom::Defined(_) => {
                // Under runtime 3-valued semantics (when.rs), `Defined(k)` yields `Some(true)`
                // when `k` is found and `None` (Unknown, propagating through all operators) when
                // missing or masked. It can never evaluate to `Some(false)` in a satisfied formula.
                if !truth {
                    return false;
                }
            }
            SatAtom::Opaque(_) => {}
        }
    }
    let mut pinned: Vec<(&crate::ContextKey, &crate::UiValue)> = Vec::new();
    for (slot, constraints) in &slot_constraints {
        if !slot_domain_satisfiable(constraints) {
            return false;
        }
        if let Some((value, _)) = constraints.iter().find(|&&(_, mask)| mask == EQUAL) {
            pinned.push((slot, value));
        }
    }
    for (left, right, mask) in pair_masks {
        if let (Some((_, a)), Some((_, b))) = (
            pinned.iter().find(|(s, _)| *s == left),
            pinned.iter().find(|(s, _)| *s == right),
        ) {
            let Some(ord) = super::when::value_order(a, b) else {
                return false;
            };
            let bit = match ord {
                std::cmp::Ordering::Less => LESS,
                std::cmp::Ordering::Equal => EQUAL,
                std::cmp::Ordering::Greater => GREATER,
            };
            if mask & bit == 0 {
                return false;
            }
        }
    }
    true
}

fn slot_domain_satisfiable(constraints: &[(&crate::UiValue, u8)]) -> bool {
    let Some(&(first, _)) = constraints.first() else {
        return true;
    };
    let mut values: Vec<&crate::UiValue> = Vec::with_capacity(constraints.len());
    for &(value, _) in constraints {
        if super::when::value_order(first, value).is_none() {
            return false;
        }
        values.push(value);
    }
    values.sort_unstable_by(|a, b| {
        super::when::value_order(a, b).unwrap_or(std::cmp::Ordering::Equal)
    });
    values.dedup_by(|a, b| super::when::value_order(a, b) == Some(std::cmp::Ordering::Equal));
    let satisfies = |order_against: &dyn Fn(&crate::UiValue) -> u8| {
        constraints
            .iter()
            .all(|&(value, mask)| mask & order_against(value) != 0)
    };
    if has_value_below(values[0]) && satisfies(&|_| LESS) {
        return true;
    }
    for (index, &pivot) in values.iter().enumerate() {
        if satisfies(&|value| match super::when::value_order(pivot, value) {
            Some(std::cmp::Ordering::Less) => LESS,
            Some(std::cmp::Ordering::Equal) => EQUAL,
            Some(std::cmp::Ordering::Greater) => GREATER,
            None => 0,
        }) {
            return true;
        }
        if let Some(&next) = values.get(index + 1)
            && has_value_between(pivot, next)
            && satisfies(&|value| {
                if matches!(
                    super::when::value_order(pivot, value),
                    Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                ) {
                    GREATER
                } else {
                    LESS
                }
            })
        {
            return true;
        }
    }
    has_value_above(values[values.len() - 1]) && satisfies(&|_| GREATER)
}

fn has_value_below(value: &crate::UiValue) -> bool {
    match value {
        crate::UiValue::Null => false,
        crate::UiValue::Bool(b) => *b,
        crate::UiValue::I64(n) => *n > i64::MIN,
        crate::UiValue::U64(n) => *n > 0,
        crate::UiValue::Str(s) => !s.is_empty(),
        _ => true,
    }
}

fn has_value_above(value: &crate::UiValue) -> bool {
    match value {
        crate::UiValue::Null => false,
        crate::UiValue::Bool(b) => !*b,
        crate::UiValue::I64(n) => *n < i64::MAX,
        crate::UiValue::U64(n) => *n < u64::MAX,
        _ => true,
    }
}

fn has_value_between(lower: &crate::UiValue, upper: &crate::UiValue) -> bool {
    match (lower, upper) {
        (crate::UiValue::Null, crate::UiValue::Null)
        | (crate::UiValue::Bool(_), crate::UiValue::Bool(_)) => false,
        (crate::UiValue::I64(a), crate::UiValue::I64(b)) => {
            a.checked_add(1).is_some_and(|next| next < *b)
        }
        (crate::UiValue::U64(a), crate::UiValue::U64(b)) => {
            a.checked_add(1).is_some_and(|next| next < *b)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WhenExpr::{And, Defined, Ge, Le, Ne, Not, Or};
    use WhenOperand::{Slot, Value};

    #[test]
    fn different_conjuncts_can_exclude_each_alternative_in_either_order() {
        let editing = Box::new(Defined("editing".into()));
        let active = Box::new(Defined("active".into()));
        let both = And(editing.clone(), active.clone());
        let either_missing = Or(Box::new(Not(editing)), Box::new(Not(active)));
        assert!(disjoint(&both, false, &either_missing, false));
        assert!(disjoint(&either_missing, false, &both, false));
        assert!(!disjoint(&both, false, &either_missing, true));
    }

    #[test]
    fn joint_sat_proves_distributive_and_interval_mutual_exclusion() {
        let a = Box::new(Defined("a".into()));
        let b = Box::new(Defined("b".into()));
        let distributive = And(
            Box::new(Or(a.clone(), b.clone())),
            Box::new(Or(a.clone(), Box::new(Not(b)))),
        );
        let not_a = Not(a.clone());
        assert!(disjoint(&distributive, false, &not_a, false));
        assert!(disjoint(&not_a, false, &distributive, false));
        assert!(!disjoint(&distributive, false, &a, false));

        let slot = || Slot("count".into());
        let pinned = And(
            Box::new(Ge(slot(), Value(crate::UiValue::I64(1)))),
            Box::new(Le(slot(), Value(crate::UiValue::I64(1)))),
        );
        let excluded = Ne(slot(), Value(crate::UiValue::I64(1)));
        assert!(disjoint(&pinned, false, &excluded, false));
        assert!(disjoint(&excluded, false, &pinned, false));
    }

    #[test]
    fn oversized_when_expr_falls_back_conservatively_without_panicking() {
        let mut expr = Defined("k0".into());
        for i in 1..=300 {
            expr = And(Box::new(expr), Box::new(Defined(format!("k{i}").into())));
        }
        assert!(!disjoint(&expr, false, &Not(Box::new(expr.clone())), false));
    }
}
